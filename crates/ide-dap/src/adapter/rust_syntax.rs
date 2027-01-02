//! No LLDB adapter evaluates Rust. lldb-dap parses conditions and watches as C/C++, so a Rust method
//! call or `Some(..)` fails with a C parse error. CodeLLDB has expressions of its own: variables, fields,
//! indexes and operators, and strings compare, but nothing is called; a condition it cannot parse holds
//! every time. Such expressions are refused with a message that says why, instead of the parser's.

use std::path::Path;

pub const LLDB_DAP: &str = "lldb-dap";
const CODELLDB: &str = "codelldb";

/// The first piece of `expr` that only Rust understands, outside string and character literals.
pub fn rust_only(expr: &str) -> Option<String> {
    unknown(expr, false)
}

/// The first piece of `expr` that CodeLLDB cannot parse. `/py …`, `/nat …` and `/se …` choose another language.
fn codelldb_refuses(expr: &str) -> Option<String> {
    if expr.trim_start().starts_with('/') { None } else { unknown(expr, true) }
}

/// `codelldb`: strings compare, and no function is called either.
fn unknown(expr: &str, codelldb: bool) -> Option<String> {
    let code = blank_literals(expr);
    let b = code.as_bytes();
    let word_at = |start: usize| -> &str {
        let end = code[start..].find(|c: char| !(c.is_alphanumeric() || c == '_')).map_or(code.len(), |n| start + n);
        &code[start..end]
    };
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        let starts_word = (c.is_ascii_alphabetic() || c == b'_') && (i == 0 || !is_ident(b[i - 1]));
        if starts_word {
            let word = word_at(i);
            let end = i + word.len();
            let after = code[end..].trim_start();
            // `x.len()`: a method call on a value. C has none on Rust's types.
            if i > 0 && b[i - 1] == b'.' && after.starts_with('(') {
                return Some(format!(".{word}()"));
            }
            if after.starts_with('!') && !after.starts_with("!=") {
                return Some(format!("{word}!"));
            }
            if matches!(word, "Some" | "None" | "Ok" | "Err") {
                return Some(word.to_owned());
            }
            if matches!(word, "as" | "if" | "let" | "match" | "impl" | "dyn" | "move") && i > 0 {
                return Some(word.to_owned());
            }
            if codelldb && after.starts_with('(') {
                return Some(format!("{word}()"));
            }
            i = end;
            continue;
        }
        if code[i..].starts_with("..") {
            return Some("..".into());
        }
        // A closure `|x| ...`: a bar right after an opening bracket, a comma or the start.
        if c == b'|' && !code[i..].starts_with("||") {
            let before = code[..i].trim_end();
            if before.is_empty() || before.ends_with(['(', ',']) {
                return Some("|…|".into());
            }
        }
        // `x?`: the question-mark operator (C's conditional always has a `:` later).
        if c == b'?' && !code[i..].contains(':') {
            return Some("?".into());
        }
        if !codelldb && (code[i..].starts_with("== \"") || code[i..].starts_with("==\"")) {
            return Some("== \"…\"".into());
        }
        i += 1;
        while !code.is_char_boundary(i) {
            i += 1;
        }
    }
    None
}

fn is_ident(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}

/// `expr` with the contents of string and character literals replaced by spaces (the quotes stay).
fn blank_literals(expr: &str) -> String {
    let mut out = String::with_capacity(expr.len());
    let (mut inside, mut escaped) = (false, false);
    let mut chars = expr.chars();
    while let Some(c) = chars.next() {
        if !inside && c == '\'' {
            out.push(c);
            if let Some(len) = char_literal(chars.as_str()) {
                out.extend(std::iter::repeat_n(' ', len));
                out.push('\'');
                chars.nth(len);
            }
        } else if !inside {
            inside = c == '"';
            out.push(c);
        } else if escaped || c == '\\' {
            escaped = !escaped;
            out.push(' ');
        } else if c == '"' {
            inside = false;
            out.push(c);
        } else {
            out.push(' ');
        }
    }
    out
}

/// The number of characters of a character literal's contents at the start of `rest`, which follows its opening
/// quote (`a'`, `\\n'`, `\\u{1F600}'`); `None` for a lifetime or a lone quote.
fn char_literal(rest: &str) -> Option<usize> {
    let mut chars = rest.chars();
    let len = match chars.next()? {
        '\\' => match chars.next()? {
            'u' | 'x' => 2 + chars.take_while(|c| *c != '\'').count(),
            _ => 2,
        },
        '\'' => return None,
        _ => {
            if chars.next()? != '\'' {
                return None;
            }
            1
        }
    };
    rest.chars().nth(len).filter(|c| *c == '\'').map(|_| len)
}

/// Why `adapter` cannot evaluate the Rust expression `expr`; `None` when it can, or knows better itself.
pub fn refusal(adapter: &str, expr: &str) -> Option<String> {
    let own = expr.trim();
    Some(match adapter {
        LLDB_DAP => format!(
            "`{own}` uses Rust syntax ({}), but lldb-dap evaluates expressions as C. Compare a number or bool \
             variable with C operators (`i > 2`). CodeLLDB also compares strings and knows the length of a collection.",
            rust_only(expr)?
        ),
        CODELLDB => format!(
            "CodeLLDB cannot evaluate {} in `{own}`. It knows variables, fields, indexes and operators \
             (`v[0] == \"a\" && i > 2`), and a length as `/py len($v) > 2`.",
            codelldb_refuses(expr)?
        ),
        _ => return None,
    })
}

/// Whether `path` is a Rust source file.
pub fn is_rust_source(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "rs")
}

/// Whether `dir` or a folder above it holds a `Cargo.toml`: the session debugs a Rust program.
pub fn in_cargo_project(dir: &Path) -> bool {
    dir.ancestors().take(8).any(|d| d.join("Cargo.toml").is_file())
}

/// The condition to send for a breakpoint in `path`, or the message that refuses it.
pub fn check_condition(adapter: &str, path: &Path, condition: &str) -> Result<(), String> {
    match refusal(adapter, condition).filter(|_| is_rust_source(path)) {
        Some(message) => Err(message),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_ascii_identifiers_do_not_panic() {
        assert_eq!(rust_only("π > 0"), None);
        assert_eq!(rust_only("π.len() > 0").as_deref(), Some(".len()"));
    }

    #[test]
    fn finds_rust_only_syntax() {
        for (expr, fragment) in [
            ("x.len() > 2", ".len()"),
            ("v.is_empty()", ".is_empty()"),
            ("o == Some(3)", "Some"),
            ("n as i32 > 1", "as"),
            ("matches!(e, Err(_))", "matches!"),
            ("(0..3).contains(&i)", ".."),
            ("v.iter().any(|x| *x > 2)", ".iter()"),
            ("s == \"a\"", "== \"…\""),
            ("x.unwrap() == 1", ".unwrap()"),
        ] {
            assert_eq!(rust_only(expr).as_deref(), Some(fragment), "{expr}");
        }
    }

    #[test]
    fn plain_c_expressions_pass() {
        for expr in [
            "x > 2",
            "v.len > 2",
            "i == 3 && n != 1",
            "a ? b : c",
            "p->next == 0",
            "!done",
            "count != 0",
            "x || y",
            "strcmp(name, \"a\") == 0",
            "f(1)",
            "label == 'x'",
            "ch == '?'",
            "ch == '\\''",
            "i < matches",
        ] {
            assert_eq!(rust_only(expr), None, "{expr}");
        }
    }

    #[test]
    fn literal_contents_are_not_code() {
        assert_eq!(rust_only("strcmp(s, \"x.len()\") == 0"), None);
        assert_eq!(rust_only("c == '.' && d == '|'"), None);
        assert_eq!(rust_only("c == '?' || x.len() > 0").as_deref(), Some(".len()"));
    }

    /// Tried with CodeLLDB 1.12.3.
    #[test]
    fn what_codelldb_evaluates() {
        for (expr, fragment) in
            [("all.len() == 2", ".len()"), ("o == Some(3)", "Some"), ("n as i64 > 1", "as"), ("len(all) == 2", "len()")]
        {
            assert_eq!(codelldb_refuses(expr).as_deref(), Some(fragment), "{expr}");
        }
        for expr in ["all[0] == \"item 0\"", "n == 0 || !(r.start > 1)", "/py len($all) == 2", "/nat f(1)", "&n"] {
            assert_eq!(codelldb_refuses(expr), None, "{expr}");
        }
    }

    #[test]
    fn conditions_of_rust_files_are_refused_with_the_reason() {
        let rs = Path::new("/p/src/main.rs");
        for adapter in [LLDB_DAP, CODELLDB] {
            let message = check_condition(adapter, rs, "v.len() > 2").unwrap_err();
            assert!(message.contains("v.len() > 2"), "{message}");
            assert!(check_condition(adapter, Path::new("/p/main.cpp"), "v.size() > 2").is_ok());
            assert!(check_condition(adapter, rs, "i > 2 && done").is_ok());
        }
        assert!(check_condition("gdb", rs, "v.len() > 2").is_ok());
    }
}
