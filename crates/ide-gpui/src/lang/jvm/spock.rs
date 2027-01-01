//! Spock run targets of a Groovy file: the feature methods of its specifications (`def "adds two numbers"()`) and
//! the classes holding them. Spock tells a feature from a helper method by its blocks, so a feature here is a method
//! with a `given:`, `when:`, `expect:`… label in its body, whichever base specification the class extends.

use crate::exec::targets::{Kind, Target};
use regex::Regex;
use std::sync::LazyLock;

macro_rules! patterns {
    ($($name:ident = $re:expr;)*) => {
        $(static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new(&$re.replace("IDENT", IDENT)).expect("a valid pattern"));)*
    };
}

const IDENT: &str = r"[\p{XID_Start}$_][\p{XID_Continue}$]*";
/// Methods Spock calls around features; blocks in them mean nothing.
const FIXTURES: [&str; 4] = ["setup", "cleanup", "setupSpec", "cleanupSpec"];
/// Strings nested in the interpolations of others.
const MAX_NESTED: usize = 64;

patterns! {
    TOKEN = r#"[{}()\[\]]|"[^"]*"|IDENT"#;
    TYPE = r"^(class|interface|trait|enum)\s+(IDENT)([^{}]*)\{";
    PACKAGE = r"(?m)^\s*package\s+(IDENT(?:\.IDENT)*)";
    PARAMS = r"^\s*\(";
    BODY = r"^\s*(?:throws\s[^{}()]*)?\{";
    BLOCK = r"^(?:given|setup|when|then|expect|cleanup|where|filter)\s*:(?:[^:]|$)";
    ABSTRACT = r"\babstract\s+(?:(?:public|protected|private|static)\s+)*$";
    EXTENDS = r"\bextends\b";
    OPERAND = r#"(?:[\p{XID_Continue}$)\]}"'/]|\+\+|--)$"#;
    KEYWORD = r"\b(?:return|in|assert|case)$";
    UNSUPPORTED_ESCAPE = r#"\\[^"'$]"#;
    ESCAPE = r"\\(.)";
}

/// The opening quote of a string at `i`: `"`, `'`, their tripled forms, `/` (slashy) or `$/` (dollar slashy).
fn quote_at(src: &str, i: usize) -> Option<&'static str> {
    let rest = &src[i..];
    if let Some(quote) = ["\"\"\"", "'''", "\"", "'"].into_iter().find(|q| rest.starts_with(q)) {
        return Some(quote);
    }
    let slashy = ["/", "$/"].into_iter().find(|q| rest.starts_with(q))?;
    // After an operand on the same line `/` divides.
    let line = src[..i].rfind('\n').map_or(0, |n| n + 1);
    let before = src[src.floor_char_boundary(line.max(i.saturating_sub(100)))..i].trim_end();
    (!OPERAND.is_match(before) || KEYWORD.is_match(before)).then_some(slashy)
}

/// Offset after the string opened by `quote` at `i`, unless it isn't closed.
fn string_end(src: &str, i: usize, quote: &str, nested: usize) -> Option<usize> {
    if nested > MAX_NESTED {
        return None;
    }
    let close = if quote == "$/" { "/$" } else { quote };
    let mut j = i + quote.len();
    while let Some(c) = src[j..].chars().next() {
        let rest = &src[j..];
        if rest.starts_with(close) {
            return Some(j + close.len());
        }
        if c == '\n' && matches!(quote, "\"" | "'") {
            return None;
        }
        let escaped = rest[c.len_utf8()..].chars().next().filter(|n| match quote {
            "/" => c == '\\' && *n == '/',
            "$/" => c == '$' && matches!(n, '$' | '/'),
            _ => c == '\\',
        });
        if let Some(n) = escaped {
            j += c.len_utf8() + n.len_utf8();
        } else if rest.starts_with("${") && !quote.starts_with('\'') {
            // The interpolated expression has strings and braces of its own.
            let mut depth = 0;
            j += 1;
            while let Some(c) = src[j..].chars().next() {
                j = match quote_at(src, j) {
                    Some(inner) => string_end(src, j, inner, nested + 1)?,
                    None => j + c.len_utf8(),
                };
                depth += i32::from(c == '{') - i32::from(c == '}');
                if depth <= 0 {
                    break;
                }
            }
        } else {
            j += c.len_utf8();
        }
    }
    None
}

/// `src` with comments and string contents blanked, each string between `"`s; offsets and lines are kept.
fn blank_strings(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let blank = |out: &mut String, s: &str| out.extend(s.bytes().map(|b| if b == b'\n' { '\n' } else { ' ' }));
    while let Some(c) = src[out.len()..].chars().next() {
        let i = out.len();
        let rest = &src[i..];
        let line_end = || rest.find('\n').map_or(src.len(), |n| i + n);
        if rest.starts_with("//") {
            blank(&mut out, &src[i..line_end()]);
            continue;
        }
        if let Some(comment) = rest.strip_prefix("/*") {
            let end = comment.find("*/").map_or(src.len(), |n| i + n + 4);
            blank(&mut out, &src[i..end]);
            continue;
        }
        let quote = quote_at(src, i);
        if let Some(end) = quote.and_then(|q| string_end(src, i, q, 0)) {
            out.push('"');
            blank(&mut out, &src[i + 1..end - 1]);
            out.push('"');
        } else if matches!(quote, Some("\"" | "'")) {
            // Being typed: it ends with its line.
            blank(&mut out, &src[i..line_end()]);
        } else {
            out.push(if quote.is_some() { ' ' } else { c });
        }
    }
    out
}

/// Whether a class header (what follows the name) has a superclass, not just a bounded type parameter.
fn has_superclass(header: &str) -> bool {
    let mut depth = 0;
    let outside: String = header
        .chars()
        .filter(|c| {
            let before = depth;
            depth += i32::from(*c == '<') - i32::from(*c == '>');
            before == 0
        })
        .collect();
    EXTENDS.is_match(&outside)
}

/// Offset after the bracket closing the one at `open`.
fn bracket_end(code: &str, open: usize) -> Option<usize> {
    let mut depth = 0;
    for (i, b) in code.bytes().enumerate().skip(open) {
        match b {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i + 1);
                }
            }
            _ => {}
        }
    }
    None
}

/// The method name a string literal spells, or `None` for one with control or Unicode escapes.
fn literal_name(literal: &str) -> Option<String> {
    let quote = ["\"\"\"", "'''", "\"", "'"].into_iter().find(|q| literal.starts_with(q))?.len();
    let raw = literal.get(quote..literal.len().checked_sub(quote)?)?;
    if raw.contains('\n') || UNSUPPORTED_ESCAPE.is_match(&raw.replace("\\\\", "")) {
        return None;
    }
    Some(ESCAPE.replace_all(raw, "$1").into_owned()).filter(|name| !name.is_empty())
}

/// A specification: its target, and whether one of its features was found.
struct Suite {
    target: Target,
    found: bool,
}

/// What an open bracket belongs to.
enum Scope {
    /// A type's body, with its binary name; `None` as the suite when it can't run (abstract, no superclass).
    Type {
        class: String,
        suite: Option<usize>,
    },
    /// A method's, until one of its blocks shows that it is a feature.
    Method {
        target: Target,
        suite: usize,
    },
    Other,
}

pub fn targets(src: &str) -> Vec<Target> {
    let code = blank_strings(src);
    let package = PACKAGE.captures(&code).map(|c| c[1].to_owned());
    let (mut suites, mut found): (Vec<Suite>, Vec<Target>) = (Vec::new(), Vec::new());
    let mut scopes: Vec<Scope> = Vec::new();
    let (mut row, mut counted, mut next) = (0, 0, 0);
    while let Some(token) = TOKEN.find_at(&code, next) {
        let at = token.start();
        next = token.end();
        row += code.as_bytes()[counted..at].iter().filter(|b| **b == b'\n').count() as u32;
        counted = at;
        match token.as_str() {
            "(" | "[" | "{" => {
                scopes.push(Scope::Other);
                continue;
            }
            ")" | "]" | "}" => {
                scopes.pop();
                continue;
            }
            _ => {}
        }
        let (outer, suite) = match scopes.last_mut() {
            Some(Scope::Other) => continue,
            Some(scope @ Scope::Method { .. }) => {
                let line = code[..at].rfind('\n').map_or(0, |n| n + 1);
                let before = code[line..at].trim_end();
                if (before.is_empty() || before.ends_with(['{', '}', ';']))
                    && BLOCK.is_match(&code[at..])
                    && let Scope::Method { target, suite } = std::mem::replace(scope, Scope::Other)
                {
                    suites[suite].found = true;
                    found.push(target);
                }
                continue;
            }
            Some(Scope::Type { class, suite }) => (Some(class.clone()), *suite),
            None => (None, None),
        };
        let ty = if code[..at].ends_with('.') { None } else { TYPE.captures(&code[at..]) };
        if let Some(ty) = ty {
            let name = &ty[2];
            let class = match (&outer, &package) {
                (Some(outer), _) => format!("{outer}${name}"),
                (None, Some(package)) => format!("{package}.{name}"),
                (None, None) => name.to_owned(),
            };
            let before = &code[code.floor_char_boundary(at.saturating_sub(100))..at];
            let runs = &ty[1] == "class" && has_superclass(&ty[3]) && !ABSTRACT.is_match(before);
            let suite = runs.then(|| {
                let target = Target { row, kind: Kind::Suite, name: name.to_owned(), path: vec![class.clone()] };
                suites.push(Suite { target, found: false });
                suites.len() - 1
            });
            scopes.push(Scope::Type { class, suite });
            next = at + ty[0].len();
        } else if let Some(suite) = suite
            && let Some(open) = PARAMS.find(&code[next..])
            && let Some(params) = bracket_end(&code, next + open.end() - 1)
            && let Some(body) = BODY.find(&code[params..])
        {
            let word = token.as_str();
            let name = if word.starts_with('"') { literal_name(&src[at..next]) } else { Some(word.to_owned()) };
            scopes.push(match name.filter(|n| !FIXTURES.contains(&n.as_str())) {
                Some(name) => {
                    let of = &suites[suite].target;
                    let path = vec![of.path[0].clone(), name.clone()];
                    let target = Target { row, kind: Kind::Test, name: format!("{}.{name}", of.name), path };
                    Scope::Method { target, suite }
                }
                None => Scope::Other,
            });
            next = params + body.end();
        }
    }
    found.extend(suites.into_iter().filter(|s| s.found).map(|s| s.target));
    found.sort_by_key(|t| (t.row, t.kind != Kind::Suite));
    found
}

/// A feature's name in Gradle's `--tests`, which reads what follows the last `.` as the method.
pub fn gradle_filter(feature: &str) -> String {
    feature.replace('.', "*")
}

/// A feature's name in Surefire's `-Dtest`, whose patterns are split at `,` and `+` and take `%regex[…]`.
pub fn maven_filter(feature: &str) -> String {
    feature.replace([',', '+', '[', ']'], "?")
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn detect(src: &str) -> Vec<(u32, String)> {
        targets(src).into_iter().map(|t| (t.row, t.path.join("/"))).collect()
    }

    fn check(src: &str, expected: &[(u32, &str)]) {
        let expected: Vec<_> = expected.iter().map(|(row, path)| (*row, (*path).to_owned())).collect();
        assert_eq!(detect(src), expected, "{src}");
    }

    fn spec(body: &str) -> String {
        format!("class CalcSpec extends Specification {{\n{body}\n}}")
    }

    #[test]
    fn finds_specifications_and_their_features_not_helpers_and_fixture_methods() {
        let src = r##"package com.acme

import spock.lang.*

@Stepwise
class CalcSpec extends Specification implements Fixtures<Calc> {
  @Shared def calc = new Calc("x")
  def setup() { calc.reset() }

  def "adds two numbers"() {
    expect:
    calc.add(1, 1) == 2
  }

  @Unroll("#a")
  @Requires({ os.linux })
  void 'max of #a and #b'(int a,
      int b) throws IOException {
    expect: Math.max(a, b) == b
    where:
    a | b
    1 | 2
  }

  def plainName() { given: def x = 1; when: x++; then: x == 2 }

  private int helper() { call(expect: 1, when: 2) }
}"##;
        check(
            src,
            &[
                (5, "com.acme.CalcSpec"),
                (9, "com.acme.CalcSpec/adds two numbers"),
                (16, "com.acme.CalcSpec/max of #a and #b"),
                (24, "com.acme.CalcSpec/plainName"),
            ],
        );
        let names: Vec<_> = targets(src).into_iter().map(|t| t.name).collect();
        assert_eq!(names, ["CalcSpec", "CalcSpec.adds two numbers", "CalcSpec.max of #a and #b", "CalcSpec.plainName"]);
    }

    #[test]
    fn knows_a_specification_by_its_features() {
        check(
            "class LoginSpec extends BaseSpec {\n  def \"logs in\"() {\n    when:\n    go()\n  }\n}",
            &[(0, "LoginSpec"), (1, "LoginSpec/logs in")],
        );
        for none in [
            "class Plain {\n  def \"a\"() {\n    expect: true\n  }\n}",
            "class Job extends Base {\n  def run() { step(when: 1) }\n}",
            "trait T extends Base {\n  def \"a\"() { expect: true }\n}",
            "class T<X extends List<Y>> {\n  def \"a\"() { expect: true }\n}",
            "abstract class Base extends Specification {\n  def \"a\"() { expect: true }\n}",
            "class CalcSpec extends Specification {\n  def \"a\"(",
        ] {
            check(none, &[]);
        }
        check(&spec("  def setup() { given: \"a clean db\" }\n  def cleanupSpec() { expect: true }"), &[]);
        check(&spec("  def \"a\"() {\n    run {\n      expect: 1\n    }\n  }"), &[]);
        check(&spec("  def job = {\n    expect: 1\n  }"), &[]);
        check("class T<X extends Y> extends Base<X> {\n  def a() { expect: true }\n}", &[(0, "T"), (1, "T/a")]);
    }

    #[test]
    fn names_classes_as_the_jvm_does() {
        check(
            "package com.größe\nclass ÄSpec extends Specification {\n  def \"é\"() { expect: true }\n}",
            &[(1, "com.größe.ÄSpec"), (2, "com.größe.ÄSpec/é")],
        );
        check(
            "class Outer {\n  static class InnerSpec extends Specification {\n    def \"a\"() { expect: true }\n  }\n}",
            &[(1, "Outer$InnerSpec"), (2, "Outer$InnerSpec/a")],
        );
    }

    #[test]
    fn strings_and_comments_hold_no_braces_and_blocks() {
        let body = r#"  def "a"() {
    expect:
    text ==~ /it's \{ {2/
    "${list.collect { "}" }} {" != '''
  }}} "''' && 6 / 2 == 3 // }
  }
  /* def 'commented out'() { expect: true } */
  def helper() { """
    expect: x
  """ }
  def "b"() { expect: true }"#;
        check(&spec(body), &[(0, "CalcSpec"), (1, "CalcSpec/a"), (11, "CalcSpec/b")]);
        for code in [
            "x ==~ /(?x) {\n it's /",
            "x == $/{ it's a $/ \" /$",
            "\"x\" || 1\n/{/ || 2",
            "x == /{\\\\\\/ '/",
            "\"${list.collect {\n  \"{\" }}\"",
            "x / 2 == y / (3) // '{",
            "x == \"${y",
        ] {
            let src = spec(&format!("  def \"a\"() {{\n    expect:\n{code}\n  }}\n  def \"b\"() {{ expect: true }}"));
            let paths: Vec<_> = detect(&src).into_iter().map(|t| t.1).collect();
            assert_eq!(paths, ["CalcSpec", "CalcSpec/a", "CalcSpec/b"], "{src}");
        }
    }

    #[test]
    fn deeply_nested_interpolations_end() {
        let start = std::time::Instant::now();
        detect(&spec(&format!("  def a() {{\n{}", "echo \"${v\"${".repeat(2000))));
        detect(&spec(&format!("  def a() {{\n{}", "    echo \"${v\"\n    x = \"${\n".repeat(60))));
        assert!(start.elapsed().as_secs() < 5, "{:?}", start.elapsed());
    }

    #[test]
    fn names_are_read_as_groovy_reads_them() {
        let body = r#"  def "says \"hi\" for \$5"() { expect: true }
  def 'it\'s \\ ok'() { expect: true }
  def "tab\t"() { expect: true }"#;
        let expected = [(0, "CalcSpec"), (1, "CalcSpec/says \"hi\" for $5"), (2, "CalcSpec/it's \\ ok")];
        check(&spec(body), &expected);
        let windows = spec("  def \"a\"() {\n    expect:\n    true\n  }").replace('\n', "\r\n");
        check(&windows, &[(0, "CalcSpec"), (1, "CalcSpec/a")]);
    }

    #[test]
    fn wildcards_stand_for_what_the_filters_split_at() {
        assert_eq!(gradle_filter("parse (a+b, c), v1.5"), "parse (a+b, c), v1*5");
        assert_eq!(maven_filter("parse (a+b, c), v1.5 [x]"), "parse (a?b? c)? v1.5 ?x?");
    }
}
