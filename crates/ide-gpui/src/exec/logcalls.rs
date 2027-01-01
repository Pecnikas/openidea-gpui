//! The logging statements a console line can come from: the constant parts of a statement's message appear in the line,
//! in order. A textual scan, not a parse; a statement whose message has no constant text is never found.

use regex::Regex;
use std::sync::LazyLock;

/// Strings (kept) and comments (blanked), so that neither hides in the other.
static STRING_OR_COMMENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#""""(?s:.)*?"""|"(?:\\.|[^"\\\n])*"|'(?:\\.|[^'\\\n])*'|/\*(?s:.)*?\*/|//[^\n]*"#)
        .expect("a valid pattern")
});
static CALL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b\w*log(?:ger)?\w*(?:\(\))?\s*(?:\?|!!)?\.\s*(?:at\w+\(\)\s*\.\s*)?(?:trace|debug|info|warn|warning|error|fatal|severe|config|fine|finer|finest|log)\s*[({]",
    )
    .expect("a valid pattern")
});
/// `{}`, `{0}`, `%s`, `%5.2f`, `$name`, `${…}`: values the logger or the language filled in.
static PLACEHOLDER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\{\d*\}|%[-+#0,( ]*\d*(?:\.\d+)?[a-zA-Z]|\$\{[^}]*\}|\$\w+").expect("a valid pattern")
});
static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#""""(?s:.)*?"""|"(?:\\.|[^"\\\n])*"|'(?:\\.|[^'\\\n])*'|[()\[\]{},]"#).expect("a valid pattern")
});
static LITERAL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#""""(?s:.)*?"""|"(?:\\.|[^"\\\n])*""#).expect("a valid pattern"));

/// The arguments of the call whose bracket opens at `open`, two at most: a marker or a level may come first.
fn first_arguments(code: &str, open: usize) -> Vec<&str> {
    let mut args = Vec::new();
    let (mut depth, mut from) = (0, open + 1);
    for m in TOKEN.find_iter(&code[open..]) {
        match m.as_str() {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => depth -= 1,
            _ => {}
        }
        let ends = depth == 0;
        if !ends && !(depth == 1 && m.as_str() == ",") {
            continue;
        }
        args.push(&code[from..open + m.start()]);
        if ends || args.len() == 2 {
            break;
        }
        from = open + m.end();
    }
    args
}

fn unescaped(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        out.push(match c {
            '\\' => match chars.next() {
                Some('t') => '\t',
                Some('n') => '\n',
                Some('r') => '\r',
                Some('s') => ' ',
                Some(c) => c,
                None => '\\',
            },
            c => c,
        });
    }
    out
}

/// The constant parts of a message expression, up to its first line break: the console shows one line.
fn constant_parts(expression: &str) -> Vec<String> {
    let mut parts = Vec::new();
    for literal in LITERAL.find_iter(expression) {
        let literal = literal.as_str();
        let quotes = if literal.len() >= 6 && literal.starts_with("\"\"\"") { 3 } else { 1 };
        let text = unescaped(&literal[quotes..literal.len() - quotes]);
        let line = text.split(['\r', '\n']).next().unwrap_or_default();
        parts.extend(PLACEHOLDER.split(line).filter(|p| !p.is_empty()).map(str::to_owned));
        if line.len() < text.len() {
            break;
        }
    }
    parts
}

/// The 0-based lines of the logging statements in `source` that can have printed `message`.
pub fn lines(source: &str, message: &str) -> Vec<u32> {
    let code = STRING_OR_COMMENT.replace_all(source, |m: &regex::Captures| match m[0].starts_with('/') {
        true => m[0].chars().map(|c| if c == '\n' { '\n' } else { ' ' }).collect(),
        false => m[0].to_owned(),
    });
    let mut lines = Vec::new();
    for call in CALL.find_iter(&code) {
        let args = first_arguments(&code, call.end() - 1);
        let mut parts = args.into_iter().map(constant_parts);
        let Some(parts) = parts.find(|p| p.iter().any(|part| !part.trim().is_empty())) else { continue };
        let mut rest = message;
        let printed = parts.iter().all(|part| {
            let found = rest.find(part.as_str());
            rest = found.map_or(rest, |at| &rest[at + part.len()..]);
            found.is_some()
        });
        let line = code[..call.start()].matches('\n').count() as u32;
        if printed && lines.last() != Some(&line) {
            lines.push(line);
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found<'a>(source: &'a str, message: &str) -> Vec<&'a str> {
        let all: Vec<_> = source.split('\n').collect();
        lines(source, message).into_iter().map(|l| all[l as usize].trim()).collect()
    }

    #[test]
    fn a_statement_is_found_by_the_constant_parts_of_its_message_in_order() {
        let source = r#"
class OrderService {
  void save(int id) {
    log.info("Saving order {} of {}", id, user);
    log.info("Order {} saved", id);
    LOGGER.warn("of Saving order " + id);
    System.out.println("Saving order 7 of ann");
  }
}"#;
        assert_eq!(found(source, " - Saving order 7 of ann"), [r#"log.info("Saving order {} of {}", id, user);"#]);
        assert_eq!(found(source, ": Order 7 saved"), [r#"log.info("Order {} saved", id);"#]);
        assert!(found(source, ": Order 7 rejected").is_empty());
        assert_eq!(lines("log.info(\"Done\");\nlog.warn(\"Done\");", "Done"), [0, 1]);
    }

    #[test]
    fn the_calls_of_each_logging_api_are_read() {
        for (statement, message) in [
            (r#"logger.error(MARKER, "Can't open \"{}\"", path, e);"#, r#"Can't open "a.txt""#),
            (r#"logger.log(Level.INFO, "Started {0} in {1}", args);"#, "Started app in 3"),
            (r#"log.info(String.format("Loaded %d rows, %.1f%% done", n, p));"#, "Loaded 10 rows, 5.0% done"),
            (r#"logger.info("a" + call("x", 1) + "b");"#, "a? x b"),
            (r#"logger.info { "Order $id of ${user.name} saved" }"#, "Order 7 of ann saved"),
            (r#"logger().debug("Ready")"#, "Ready"),
            (r#"log.atInfo().log("Ready {}", x);"#, "Ready 1"),
            (r#"log.warn("first\nsecond");"#, "first"),
        ] {
            assert_eq!(lines(&format!("\n{statement}\n"), message), [1], "{statement}");
        }
        let block = "\nlog.info(\"\"\"\n      Text block\n    \"\"\");\n";
        assert!(lines(block, "      Text block").is_empty(), "its first line is empty");
    }

    #[test]
    fn comments_messages_without_constant_text_and_other_calls_are_skipped() {
        let source = r#"
// log.info("Ready");
/* log.info("Ready"); */
log.info(message);
log.info("{}", value);
catalog.show("Ready");
String url = "http://x"; log.info("Ready");"#;
        assert_eq!(found(source, "Ready"), [r#"String url = "http://x"; log.info("Ready");"#]);
    }
}
