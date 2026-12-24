//! Rails' `test "adds an item" do` in a test class (upstream `features/run/minitestSpecs.ts`): the method it makes, and
//! the pattern of the names it can have. An interpolated value is only known at run time.

use regex::Regex;
use std::sync::LazyLock;

/// A name as written, and the source of a regex that matches what it is at run time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Title {
    pub text: String,
    source: String,
}

/// What a line that starts a `test "…"` block declares.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RailsTest {
    Named(Title),
    /// All of its name is known only at run time (`test "#{name}" do`): it runs with its class.
    Unnamed,
}

const ANYTHING: &str = r"[\s\S]*";

/// Text as a regex of word characters and escapes, which neither Minitest (`/…/`) nor a shell reads differently, and
/// which Ruby matches in any locale (outside UTF-8 it reads the argument as bytes).
fn regex_source(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        match c as u32 {
            _ if c.is_ascii_alphanumeric() || matches!(c, '_' | ':' | '#') => out.push(c),
            code if code > 0xffff => out.push_str(&format!("\\u{{{code:x}}}")),
            code if code > 0x7f => out.push_str(&format!("\\u{code:04x}")),
            code => out.push_str(&format!("\\x{code:02x}")),
        }
    }
    out
}

/// The text of a double-quoted string; interpolations and escapes such as `\t` match anything.
fn double_quoted(literal: &str) -> Option<Title> {
    static PART: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(#\{[^{}]*\}|\\(?:u\{[^}]*\}|u[\da-fA-F]{4}|x[\da-fA-F]{1,2}|[0-7]{1,3}|[a-zA-Z]))|\\(.)|([^\\#]+|#)",
        )
        .unwrap()
    });
    let (mut text, mut source, mut fixed) = (String::new(), String::new(), String::new());
    for part in PART.captures_iter(literal) {
        if part.get(1).is_some() {
            text.push_str(&part[0]);
            source.push_str(ANYTHING);
            continue;
        }
        let known = part.get(2).or(part.get(3)).map_or("", |m| m.as_str());
        text.push_str(known);
        source.push_str(&regex_source(known));
        fixed.push_str(known);
    }
    // An interpolation with no word around it would match every name.
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_' || c as u32 >= 0x80;
    (text == fixed || fixed.contains(word)).then_some(Title { text, source })
}

/// The Rails test a line declares.
pub fn declared(line: &str) -> Option<RailsTest> {
    static HEAD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"^\s*test\s*\(?\s*(["'].*)$"#).unwrap());
    // An interpolation with braces of its own (`#{list.map { … }}`) is not read.
    static DOUBLE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r##"^"((?:#\{[^{}]*\}|\\.|[^"\\#]|#[^{"\\]|#\\.)+#?)""##).unwrap());
    static SINGLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^'((?:\\.|[^'\\])+)'").unwrap());
    static SINGLE_ESCAPE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\\(['\\])").unwrap());
    static BLOCK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"["']\s*\)?\s*(?:do\b|\{)"#).unwrap());
    let literal = HEAD.captures(line)?.get(1)?.as_str();
    let title = if let Some(m) = DOUBLE.captures(literal) {
        double_quoted(&m[1])
    } else {
        SINGLE.captures(literal).map(|m| {
            let text = SINGLE_ESCAPE.replace_all(&m[1], "$1").into_owned();
            Title { source: regex_source(&text), text }
        })
    };
    match title {
        Some(title) => Some(RailsTest::Named(title)),
        None => BLOCK.is_match(literal).then_some(RailsTest::Unnamed),
    }
}

impl Title {
    /// The method Rails makes of the test.
    pub fn method(&self) -> String {
        static SPACE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").unwrap());
        format!("test_{}", SPACE.replace_all(&self.text, "_"))
    }

    /// Regex source over `Class#method` for the test in `class`: `test_adds_an_item`, or `test_0001_adds an item` with
    /// the minitest-spec-rails gem. The number has a leading zero, so that `test "page"` isn't taken for
    /// `test "2024 page"`.
    pub fn pattern(&self, class: &str) -> String {
        static WILDCARDS: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"\[\\s\\S\]\*(?:(?:\\x20|\\x09)*\[\\s\\S\]\*)+").unwrap());
        static SPACES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?:\\x20|\\x09)+").unwrap());
        // Several wildcards in a row are slow to fail.
        let name = WILDCARDS.replace_all(&self.source, regex::NoExpand(ANYTHING));
        // An empty value leaves one `_` for the whitespace on both sides of it.
        let method = SPACES.replace_all(&name, "_").replace(r"_[\s\S]*_", r"_(?:[\s\S]*_)?");
        format!(r"^{class}#test_(?:{method}|0\d{{3}}_{name})$")
    }
}

/// The pattern of the test `class` declares on `row` of `text`, when it is one of Rails'.
pub fn pattern_at(text: &str, row: u32, class: &str) -> Option<String> {
    match declared(text.lines().nth(row as usize)?)? {
        RailsTest::Named(title) => Some(title.pattern(class)),
        RailsTest::Unnamed => None,
    }
}

/// Whether the result at `path` (`[class, method]`) is of the test with this pattern.
pub fn is_result(path: &[String], pattern: &Regex) -> bool {
    matches!(path, [.., class, method] if pattern.is_match(&format!("{class}#{method}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pattern(literal: &str) -> String {
        pattern_at(&format!("class TopTest\n  test {literal} do"), 1, "TopTest").unwrap()
    }

    fn matches(literal: &str, name: &str) -> bool {
        Regex::new(&pattern(literal)).unwrap().is_match(name)
    }

    #[test]
    fn a_test_has_the_name_rails_or_the_spec_gem_gives_it() {
        assert_eq!(
            pattern(r#""returns 404 (not found)""#),
            r"^TopTest#test_(?:returns_404_\x28not_found\x29|0\d{3}_returns\x20404\x20\x28not\x20found\x29)$"
        );
        assert_eq!(
            pattern(r#""says \"hi\" \\ bye""#),
            r"^TopTest#test_(?:says_\x22hi\x22_\x5c_bye|0\d{3}_says\x20\x22hi\x22\x20\x5c\x20bye)$"
        );
        assert_eq!(pattern(r"'it\'s'"), r"^TopTest#test_(?:it\x27s|0\d{3}_it\x27s)$");
        assert_eq!(pattern(r#"'a \"b'"#), r"^TopTest#test_(?:a_\x5c\x22b|0\d{3}_a\x20\x5c\x22b)$");
        assert_eq!(pattern(r#""<=>""#), r"^TopTest#test_(?:\x3c\x3d\x3e|0\d{3}_\x3c\x3d\x3e)$");
        assert!(matches(r#""page""#, "TopTest#test_0003_page"));
        assert!(!matches(r#""page""#, "TopTest#test_2024_page"));
        assert!(matches("\"party 🎉\"", "TopTest#test_party_🎉"));
        assert!(!matches("\"party 🎉\"", "TopTest#test_party_🚀"));
    }

    #[test]
    fn an_interpolated_value_matches_whatever_it_is_at_run_time() {
        let adds = r##""adds #{n} items""##;
        assert_eq!(pattern(adds), r"^TopTest#test_(?:adds_(?:[\s\S]*_)?items|0\d{3}_adds\x20[\s\S]*\x20items)$");
        for name in ["test_adds_3_items", "test_0002_adds 3 items", "test_adds_items"] {
            assert!(matches(adds, &format!("TopTest#{name}")), "{name}");
        }
        for name in ["TopTest#test_drops_3_items", "OtherTest#test_adds_3_items", "TopTest#test_adds_subitems"] {
            assert!(!matches(adds, name), "{name}");
        }
        assert!(matches(r##""#{a} #{b}#{c} adds""##, "TopTest#test_1_23_adds"));
        assert!(matches(r##""in #{h["a"]}: ok""##, "TopTest#test_in_b:_ok"));
        // Only double quotes interpolate.
        assert!(!matches("'adds #{n} items'", "TopTest#test_adds_3_items"));
        assert!(matches("'adds #{n} items'", "TopTest#test_adds_#{n}_items"));
        // Several values in a row are one wildcard.
        assert_eq!(pattern(r##""#{a} #{b} #{c} #{d}#{e} ok""##), r"^TopTest#test_(?:[\s\S]*_ok|0\d{3}_[\s\S]*\x20ok)$");
    }

    #[test]
    fn a_name_only_known_at_run_time_and_other_code() {
        for name in [r##""#{name}""##, r##""#{a} #{b}""##, r##""adds #{list.map { |x| x }}""##] {
            assert_eq!(declared(&format!("  test {name} do")), Some(RailsTest::Unnamed), "{name}");
        }
        for line in ["  test = \"x\"", "  tests \"x\" do", "  test name do", "  test \"open", "  # test \"x\" do"] {
            assert_eq!(declared(line), None, "{line}");
        }
        assert!(matches(r##""item #1""##, "TopTest#test_item_#1"));
    }
}
