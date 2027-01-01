//! The two values of a failed equality in a Swift test: XCTest's message, and the expression Swift Testing's event
//! stream gives with an issue. Neither says which one is expected.

use super::Comparison;
use super::cpp::is_balanced;
use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;

static XCT_EQUAL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"^XCTAssertEqual(?:WithAccuracy)? failed: \(""#).expect("a valid pattern"));
/// Ends the second value, with the accuracy; the test's own message follows (on Linux, its dash without one, too).
static XCT_END: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?m)"\)(?: \+/- \("[^"\n]*"\))?(?: -(?: |$)|$)"#).expect("a valid pattern"));

/// Whether `line` starts the message of a failed `XCTAssertEqual`.
pub(crate) fn is_equality(line: &str) -> bool {
    XCT_EQUAL.is_match(line)
}

/// Reads `XCTAssertEqual failed: ("a") is not equal to ("b") - message`, and how many lines of `text` it takes up to
/// the end of the values. They are not escaped: `None` when one holds text that could as well end it.
pub(crate) fn equality(text: &str) -> Option<(Option<Comparison>, usize)> {
    let values = &text[XCT_EQUAL.find(text)?.end()..];
    let mut parts = values.split("\") is not equal to (\"");
    let (left, right) = (parts.next()?, parts.next()?);
    let mut ends = XCT_END.find_iter(right);
    let end = ends.next()?.start();
    if parts.next().is_some() || ends.next().is_some() {
        return None;
    }
    let right = &right[..end];
    Some((sides(left, right), left.matches('\n').count() + right.matches('\n').count() + 1))
}

/// The values of `#expect(a == b)`, from its expression.
pub(crate) fn of_expression(expression: &Value) -> Option<Comparison> {
    let [left, right] = expression["children"].as_array()?.as_slice() else { return None };
    let source = format!("{} == {}", left["sourceCode"].as_str()?, right["sourceCode"].as_str()?);
    if expression["sourceCode"] != source {
        return None;
    }
    sides(left["runtimeValue"].as_str()?, right["runtimeValue"].as_str()?)
}

/// The same from the message of a toolchain that gives no expression (seen with Swift 6.1):
/// `Expectation failed: (a → 1) == (b → 2)`, where a side that prints as it is written has no arrow.
pub(crate) fn of_message(message: &str) -> Option<Comparison> {
    let (left, right) = message.split_once(") == ").filter(|(_, right)| !right.contains(") == "))?;
    let left = left.strip_prefix("Expectation failed: (")?;
    let left = value(left)?;
    // Else it can be a part of an operand that holds the operator.
    let whole = |side: &str| is_balanced(side) && side.matches('"').count().is_multiple_of(2);
    if !whole(left) || !whole(right) {
        return None;
    }
    let shown = right.strip_prefix('(').and_then(|r| r.strip_suffix(')')).and_then(value);
    sides(left, shown.unwrap_or(right))
}

/// What follows the arrow of `a → 1`; the source is on one line.
fn value(side: &str) -> Option<&str> {
    let (source, value) = side.split_once(" → ")?;
    (!source.is_empty() && !source.contains('\n')).then_some(value)
}

/// `None` for values that print the same, as two objects of a class or `nan`.
fn sides(left: &str, right: &str) -> Option<Comparison> {
    (left != right).then(|| Comparison::new(left, right).labelled("Left", "Right"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::prelude::v1::test;

    fn shown(c: Option<Comparison>) -> Option<(String, String)> {
        c.map(|c| {
            assert_eq!(c.labels, Some(("Left", "Right")));
            (c.expected, c.actual)
        })
    }

    fn pair(left: &str, right: &str) -> Option<(String, String)> {
        Some((left.into(), right.into()))
    }

    #[test]
    fn xctest_messages_give_their_values() {
        for (message, left, right) in [
            (r#"XCTAssertEqual failed: ("1") is not equal to ("2") - "#, "1", "2"),
            (r#"XCTAssertEqual failed: ("1") is not equal to ("2") -"#, "1", "2"),
            (r#"XCTAssertEqual failed: ("f("x")") is not equal to ("") - my message"#, r#"f("x")"#, ""),
            (r#"XCTAssertEqual failed: ("Optional(1)") is not equal to ("nil")"#, "Optional(1)", "nil"),
            (r#"XCTAssertEqual failed: ("1.0") is not equal to ("2.0") +/- ("0.1") - "#, "1.0", "2.0"),
            (r#"XCTAssertEqualWithAccuracy failed: ("1.0") is not equal to ("2.0") +/- ("0.1")"#, "1.0", "2.0"),
        ] {
            let (comparison, lines) = equality(message).unwrap();
            assert_eq!((shown(comparison), lines), (pair(left, right), 1), "{message}");
        }
        for message in [
            r#"XCTAssertNotEqual failed: ("1") is equal to ("1") - "#,
            r#"XCTAssertEqual threw error "B()" - "#,
            r#"failed - XCTAssertEqual failed: ("1") is not equal to ("2")"#,
            // Where a value ends can't be told.
            r#"XCTAssertEqual failed: ("a") is not equal to ("b") is not equal to ("c") - "#,
            r#"XCTAssertEqual failed: ("a") is not equal to ("f("b") - c") - "#,
        ] {
            assert_eq!(equality(message), None, "{message}");
        }
        assert_eq!(equality(r#"XCTAssertEqual failed: ("nan") is not equal to ("nan")"#), Some((None, 1)));
    }

    #[test]
    fn expressions_give_the_values_of_an_equality_only() {
        let expression = |source: &str, sides: &[(&str, Option<&str>)]| {
            let children: Vec<Value> =
                sides.iter().map(|(source, value)| json!({"sourceCode": source, "runtimeValue": value})).collect();
            shown(of_expression(&json!({"sourceCode": source, "runtimeValue": "false", "children": children})))
        };
        let values = [("a", Some("\"x == y\"")), ("b", Some("\"x\ny\""))];
        assert_eq!(expression("a == b", &values), pair("\"x == y\"", "\"x\ny\""));
        assert_eq!(expression("a != 1", &[("a", Some("1")), ("1", Some("2"))]), None);
        assert_eq!(expression("a == b && c", &[("a == b", Some("false")), ("c", Some("true"))]), None);
        assert_eq!(expression("a == b", &[("a", Some("1")), ("b", None)]), None);
        assert_eq!(expression("a == .nan", &[("a", Some("nan")), (".nan", Some("nan"))]), None);
        assert_eq!(expression("try f() == 2", &[]), None);
    }

    #[test]
    fn messages_give_the_values_of_an_equality_only() {
        for (text, left, right) in [
            ("(a → 1) == (b → 2)", "1", "2"),
            ("(total([1]) → 1) == 2", "1", "2"),
            ("(a → D<1>) == (D(x: 2) → D<2>)", "D<1>", "D<2>"),
            ("(a → \"héllo\nworld\") == (\"x\" → \"hello\nworld\")", "\"héllo\nworld\"", "\"hello\nworld\""),
            ("(a → P(x: 1, s: \"s\")) == P(x: 2, s: \"s\")", "P(x: 1, s: \"s\")", "P(x: 2, s: \"s\")"),
        ] {
            assert_eq!(shown(of_message(&format!("Expectation failed: {text}"))), pair(left, right), "{text}");
        }
        for text in [
            "await f() == 2",
            "a",
            "(a → 1) != 1",
            "(a → [1]).contains(2)",
            "!((a → 1) == 1 → true)",
            "(a == b → false) && (b == 2 → <not evaluated>)",
            "(a → nan) == (Float.nan → nan)",
            "(a → \"(x) == y\") == \"z\"",
            "(src → \"if f(x) == 1 {\").contains(\"y\")",
            "(src → \"a) == b\").contains(\"y\")",
            "(a → x) == y) != 3",
        ] {
            assert_eq!(of_message(&format!("Expectation failed: {text}")), None, "{text}");
        }
    }
}
