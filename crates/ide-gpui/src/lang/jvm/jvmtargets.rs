//! The run targets of Java, Kotlin and Groovy files: JUnit tests, their classes and `main`.

use crate::exec::targets::{Kind, Target};
use regex::Regex;
use std::ops::Range;
use std::sync::LazyLock;

struct Class {
    /// The binary name: `com.acme.Outer$Inner`.
    name: String,
    row: u32,
    /// `@Nested`: a run of the outer class runs its tests too.
    nested: bool,
}

enum Scope {
    Class(usize),
    Block,
    Paren,
}

/// Java and Kotlin: `@Test` methods, `main`, and their class as the suite. A class goes by its binary name
/// (`com.acme.Outer$Inner`), as Gradle, Surefire and the JUnit runner take it.
pub fn targets(text: &str, kotlin: bool) -> Vec<Target> {
    static TEST: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^@(?:[\w.]+\.)?(?:Test|ParameterizedTest|RepeatedTest|TestFactory|TestTemplate)\b")
            .expect("a valid pattern")
    });
    static NESTED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^@(?:[\w.]+\.)?Nested\b").expect("a valid pattern"));
    static CLASS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"^(?:(?:@[\w.]+(?:\((?:[^()]|\([^()]*\))*\))?|public|private|protected|internal|abstract|final|open|static",
            r"|sealed|non-sealed|strictfp|data|inner|value|annotation|enum|expect|actual|fun)\s+)*",
            r"(?:class|object|interface|enum|record|@interface)\s+(`[^`]+`|[\w$]+)",
        ))
        .expect("a valid pattern")
    });
    static FUN: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\bfun\s+(?:<[^>]*>\s*)?(?:`([^`]+)`|([\w$]+))").expect("a valid pattern"));
    static VOID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bvoid\s+([\w$]+)").expect("a valid pattern"));
    static MEMBER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\b(?:fun|val|var|init|companion|typealias)\b").expect("a valid pattern"));
    let method = if kotlin { &FUN } else { &VOID };

    let code = blank(text, kotlin);
    let package = code.lines().find_map(|l| l.trim().strip_prefix("package ")).map(|p| p.trim_end_matches(';').trim());
    let mut classes: Vec<Class> = Vec::new();
    let mut suites: Vec<usize> = Vec::new();
    let mut out: Vec<Target> = Vec::new();
    let mut scopes: Vec<Scope> = Vec::new();
    // A class whose body has not opened yet, and how many scopes were open at its declaration.
    let mut header: Option<(usize, usize)> = None;
    let (mut test, mut nested) = (false, false);
    for (row, raw) in code.lines().enumerate() {
        let (t, row) = (raw.trim(), row as u32);
        let own = scopes.iter().rev().find_map(|s| match s {
            Scope::Class(i) => Some(*i),
            _ => None,
        });
        // The arguments of an annotation, a call or a constructor go on.
        let inside =
            scopes.iter().rev().take_while(|s| !matches!(s, Scope::Class(_))).any(|s| matches!(s, Scope::Paren));
        if kotlin && !inside && MEMBER.is_match(t) {
            // The class declared before had no body.
            header = None;
        }
        test |= !inside && TEST.is_match(t);
        nested |= !inside && NESTED.is_match(t);
        if let Some(name) = CLASS.captures(t).filter(|_| !inside) {
            let name = name[1].trim_matches('`');
            // A class at the start of a line is a top-level one, whatever the braces before it say.
            let outer = own.filter(|_| raw.starts_with(char::is_whitespace));
            if outer.is_none() {
                scopes.clear();
            }
            let name = match (outer, package) {
                (Some(o), _) => format!("{}${name}", classes[o].name),
                (None, Some(package)) => format!("{package}.{name}"),
                (None, None) => name.to_owned(),
            };
            header = Some((classes.len(), scopes.len()));
            let nested = std::mem::take(&mut nested) && outer.is_some();
            classes.push(Class { name, row, nested });
            test = false;
        } else if let Some(m) = method.captures(t).filter(|_| !inside) {
            let name = m.get(1).or_else(|| m.get(2)).map_or("", |m| m.as_str());
            if test && let Some(own) = own {
                let mut suite = Some(own);
                while let Some(i) = suite.filter(|i| !suites.contains(i)) {
                    suites.push(i);
                    let outer = classes[i].name.rsplit_once('$').map(|(o, _)| o).filter(|_| classes[i].nested);
                    suite = outer.and_then(|o| classes.iter().rposition(|c| c.name == o));
                }
                let class = &classes[own].name;
                let path = vec![class.clone(), name.to_owned()];
                out.push(Target { row, kind: Kind::Test, name: format!("{}.{name}", shown(class)), path });
            } else if name == "main" && (kotlin && t.starts_with("fun main") || t.contains("static void main")) {
                let path = match own {
                    Some(i) => vec![classes[i].name.clone()],
                    // A Kotlin `main` outside a class belongs to the file's `<File>Kt` class.
                    None if kotlin => vec![package.unwrap_or_default().to_owned(), "top-level".into()],
                    None => vec![String::new()],
                };
                out.push(Target { row, kind: Kind::Main, name: "main".into(), path });
            }
            (test, nested) = (false, false);
        } else if !t.is_empty() && !t.starts_with('@') && !inside {
            (test, nested) = (false, false);
        }
        let mut quoted = false;
        for c in raw.chars() {
            match c {
                '`' if kotlin => quoted = !quoted,
                _ if quoted => {}
                '(' => scopes.push(Scope::Paren),
                ')' if matches!(scopes.last(), Some(Scope::Paren)) => {
                    scopes.pop();
                }
                '{' => scopes.push(match header.take_if(|(_, depth)| *depth == scopes.len()) {
                    Some((class, _)) => Scope::Class(class),
                    None => Scope::Block,
                }),
                '}' => {
                    while matches!(scopes.pop(), Some(Scope::Paren)) {}
                    // A lambda in the class's constructor closes without ending the header.
                    header = header.filter(|(_, depth)| *depth <= scopes.len());
                }
                _ => {}
            }
        }
    }
    out.extend(suites.into_iter().map(|i| {
        let Class { name, row, .. } = &classes[i];
        Target { row: *row, kind: Kind::Suite, name: shown(name), path: vec![name.clone()] }
    }));
    out.sort_by_key(|t| (t.row, t.kind != Kind::Suite));
    out
}

/// A class as people name it: `Outer.Inner`, without its package.
fn shown(class: &str) -> String {
    class.rsplit('.').next().unwrap_or(class).replace('$', ".")
}

/// `text` with its comments, strings and character literals blanked (their text could hold braces); lines and offsets
/// stay, and so do Kotlin's names in backticks.
pub(crate) fn blank(text: &str, kotlin: bool) -> String {
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for r in literals(text, kotlin) {
        out.push_str(&text[at..r.start]);
        out.extend(text[r.clone()].bytes().map(|b| if b == b'\n' { '\n' } else { ' ' }));
        at = r.end;
    }
    out.push_str(&text[at..]);
    out
}

/// Where the comments, strings and character literals of `text` are.
pub(crate) fn literals(text: &str, kotlin: bool) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(c) = text[at..].chars().next() {
        let rest = &text[at..];
        let line = rest.find('\n').unwrap_or(rest.len());
        let len = if rest.starts_with("//") {
            line
        } else if let Some(comment) = rest.strip_prefix("/*") {
            let end = if kotlin { nested_comment(rest) } else { comment.find("*/").map(|i| i + 4) };
            end.unwrap_or(rest.len())
        } else if rest.starts_with("\"\"\"") {
            text_block(rest, !kotlin)
        } else if c == '"' || c == '\'' {
            let mut escaped = false;
            let close = rest[1..line].find(|d| {
                let ends = d == c && !escaped;
                escaped = d == '\\' && !escaped;
                ends
            });
            close.map_or(line, |i| i + 2)
        } else {
            // A name in backticks may hold any of the above.
            let name = if c == '`' && kotlin { rest[1..line].find('`').map(|i| i + 2) } else { None };
            at += name.unwrap_or(c.len_utf8());
            continue;
        };
        out.push(at..at + len);
        at += len;
    }
    out
}

/// The length of the `"""` string `text` starts with; a closing `"""` may have more quotes before it.
fn text_block(text: &str, escapes: bool) -> usize {
    let mut at = 3;
    while let Some(i) = text[at..].find("\"\"\"") {
        at += i;
        if !(escapes && text[..at].ends_with('\\')) {
            return at + text[at..].bytes().take_while(|b| *b == b'"').count();
        }
        at += 1;
    }
    text.len()
}

/// The length of the block comment `text` starts with, where comments nest.
fn nested_comment(text: &str) -> Option<usize> {
    let (mut depth, mut at) = (0usize, 0);
    loop {
        let i = at + text[at..].find(['/', '*'])?;
        let step = match text.get(i..i + 2) {
            Some("/*") => 1,
            Some("*/") => -1,
            _ => 0,
        };
        depth = depth.saturating_add_signed(step);
        at = i + if step == 0 { 1 } else { 2 };
        if depth == 0 {
            return Some(at);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    /// `row path` of each target; a suite is its class alone, a `main` starts with `main:`.
    fn found(text: &str, kotlin: bool) -> Vec<String> {
        let show = |t: &Target| format!("{}{}", if t.kind == Kind::Main { "main:" } else { "" }, t.path.join("#"));
        targets(text, kotlin).iter().map(|t| format!("{} {}", t.row, show(t))).collect()
    }

    #[test]
    fn a_kotlin_test_named_in_backticks_keeps_its_whole_name() {
        let text = "package com.example\n\nclass LibraryTest {\n    @Test\n    fun `overdue loans`() {}\n\n    @Test fun `can't lend {twice}, \"now\"`() {}\n\n    @Test\n    fun overdue() {}\n}\n";
        let class = "com.example.LibraryTest";
        assert_eq!(
            found(text, true),
            [
                format!("2 {class}"),
                format!("4 {class}#overdue loans"),
                format!("6 {class}#can't lend {{twice}}, \"now\""),
                format!("9 {class}#overdue"),
            ]
        );
        assert_eq!(targets(text, true)[1].name, "LibraryTest.overdue loans");
    }

    #[test]
    fn nested_test_classes_go_by_their_binary_name_and_the_outer_one_goes_on_after_them() {
        let kotlin = "package a\n\nclass OrderTest {\n    @Nested\n    inner class Paid {\n        @Test\n        fun ships() {\n            listOf(1).map { it }\n        }\n\n        @Nested inner class Late {\n            @Test fun waits() {}\n        }\n    }\n\n    @Test\n    fun after() {}\n}\n\nclass `Cart test` {\n    @Test fun adds() {}\n}\n";
        assert_eq!(
            found(kotlin, true),
            [
                "2 a.OrderTest",
                "4 a.OrderTest$Paid",
                "6 a.OrderTest$Paid#ships",
                "10 a.OrderTest$Paid$Late",
                "11 a.OrderTest$Paid$Late#waits",
                "16 a.OrderTest#after",
                "19 a.Cart test",
                "20 a.Cart test#adds",
            ]
        );
        let names: Vec<_> = targets(kotlin, true).into_iter().map(|t| t.name).collect();
        assert_eq!(names[4], "OrderTest.Paid.Late.waits");
        let java = "package a;\n\nclass OrderTest {\n  private static class Clock { int now; }\n\n  @DisplayName(\"when (paid)\")\n  @Nested\n  class Paid\n  {\n    @Test void ships() { if (x) { } }\n  }\n\n  @Test\n  public void after() {}\n}\n";
        assert_eq!(
            found(java, false),
            ["2 a.OrderTest", "7 a.OrderTest$Paid", "9 a.OrderTest$Paid#ships", "13 a.OrderTest#after"]
        );
    }

    #[test]
    fn an_outer_class_is_a_suite_when_it_runs_its_nested_tests() {
        let text = |annotation: &str| {
            format!("class A {{\n    {annotation} class B {{\n        @Test void x() {{}}\n    }}\n}}\n")
        };
        assert_eq!(found(&text("@Nested"), false), ["0 A", "1 A$B", "2 A$B#x"]);
        assert_eq!(found(&text("static"), false), ["1 A$B", "2 A$B#x"]);
    }

    #[test]
    fn braces_and_declarations_in_strings_and_comments_do_not_count() {
        let kotlin = "class ATest {\n    /* class Old { /* { */ */\n    val json = \"\"\"\n        {\"class\": \"}}\"\n        class B {\n    \"\"\"\n    val c = '{'\n    // }\n    @Test fun adds() {}\n}\n";
        assert_eq!(found(kotlin, true), ["0 ATest", "8 ATest#adds"]);
        let java = "class ATest {\n    String s = \"\"\"\n        \\\"\"\" }\n        \"\"\";\n    char c = '\\'', d = '\"';\n    @Test void adds() {}\n}\n";
        assert_eq!(found(java, false), ["0 ATest", "5 ATest#adds"]);
    }

    #[test]
    fn a_class_without_a_body_or_with_a_lambda_in_its_header_owns_nothing_after_it() {
        let text = "data class Row(val n: Int)\n\nclass ATest(\n    val make: () -> Unit = { },\n) {\n    class Empty\n\n    @Test\n    fun adds() {}\n\n    companion object {\n        class Helper\n    }\n\n    @ParameterizedTest\n    @CsvSource(\n        \"1, 2\",\n    )\n    fun takes(n: Int) {}\n}\n";
        assert_eq!(found(text, true), ["2 ATest", "8 ATest#adds", "18 ATest#takes"]);
    }

    #[test]
    fn annotations_that_only_start_like_a_test_are_none() {
        let text = "@TestInstance(Lifecycle.PER_CLASS)\nclass ATest {\n    private fun helper() {}\n\n    @TestOnly\n    fun reset() {}\n\n    @Test\n    val n = 1\n    fun no() {}\n}\n";
        assert_eq!(found(text, true), Vec::<String>::new());
        assert_eq!(found("@Test\nfun loose() {}\n", true), Vec::<String>::new(), "no class to run");
    }

    #[test]
    fn an_unclosed_brace_ends_at_the_next_top_level_class() {
        let text = "class ATest {\n    @Test fun a() {\n}\n\nclass BTest {\n    @Test fun b() {}\n}\n";
        assert_eq!(found(text, true), ["0 ATest", "1 ATest#a", "4 BTest", "5 BTest#b"]);
    }

    #[test]
    fn main_belongs_to_its_nested_class_or_to_the_file() {
        let text = "package a\n\nclass App {\n    object Tool {\n        @JvmStatic\n        fun main(args: Array<String>) {}\n    }\n    companion object {\n        @JvmStatic\n        fun main(args: Array<String>) {}\n    }\n}\n\nfun main() {}\n";
        assert_eq!(found(text, true), ["5 main:a.App$Tool", "9 main:a.App", "13 main:a#top-level"]);
        let java = "class App {\n  static class Tool {\n    public static void main(String[] a) {}\n  }\n}\n";
        assert_eq!(found(java, false), ["2 main:App$Tool"]);
    }
}
