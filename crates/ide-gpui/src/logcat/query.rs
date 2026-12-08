//! Logcat filter expressions in the shape Android Studio accepts (`features/logcat/query.ts`):
//!
//! ```text
//! tag:glide            the tag contains "glide"
//! process:MyApp        the tag before " (": an iOS Simulator line's process
//! subsystem:com.apple  the tag's "(subsystem:category)" part on iOS Simulator lines
//! message:boom         the message contains "boom"
//! pid:4242             the process (or thread) id is 4242
//! level:error          the level is error (or `level:warn,error`, names or letters)
//! -tag:chatty          "not": drops matching lines
//! a b                  both, implicitly and-ed (`&` works too)
//! a|b                  either, or-ed
//! (a|b) -c             grouping
//! message~:^Tile.*     a case-insensitive regular expression
//! message:"two words"  quoted values, single or double
//! ```
//!
//! A bare word matches the tag, the message, or `#pid`.

use ide_android::{LogcatLevel, LogcatLine};
use regex::{Regex, RegexBuilder};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Tag,
    Process,
    Subsystem,
    Message,
    Pid,
    Level,
    Text,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Term {
    pub field: Field,
    pub value: String,
    /// `key~:value`: `value` is a regular expression.
    pub regex: bool,
}

#[derive(Debug)]
enum Node {
    Term(Matcher),
    Not(Box<Node>),
    And(Vec<Node>),
    Or(Vec<Node>),
}

#[derive(Debug)]
enum Test {
    Contains(String),
    Empty,
    Regex(Regex),
}

#[derive(Debug)]
enum Matcher {
    Text { field: Field, test: Test, hash: Option<String> },
    Pid(Option<i32>),
    Levels(Vec<LogcatLevel>),
}

/// A compiled filter. Every line passes when the query is empty or invalid.
#[derive(Debug, Default)]
pub struct Filter {
    node: Option<Node>,
    /// Why an invalid query was ignored.
    pub error: Option<String>,
}

fn field_of(key: &str) -> Option<Field> {
    Some(match key {
        "tag" => Field::Tag,
        "process" => Field::Process,
        "subsystem" => Field::Subsystem,
        "message" | "msg" => Field::Message,
        "pid" => Field::Pid,
        "level" => Field::Level,
        _ => return None,
    })
}

fn level_named(name: &str) -> Option<LogcatLevel> {
    Some(match name {
        "verbose" | "v" => LogcatLevel::Verbose,
        "debug" | "d" => LogcatLevel::Debug,
        "info" | "i" => LogcatLevel::Info,
        "warn" | "warning" | "w" => LogcatLevel::Warn,
        "error" | "e" => LogcatLevel::Error,
        "fatal" | "assert" | "a" | "f" => LogcatLevel::Fatal,
        "unknown" => LogcatLevel::Unknown,
        _ => return None,
    })
}

/// Splits one word into a term. Unknown `key:value` pairs stay plain text.
pub fn term(raw: &str) -> Term {
    if let Some(colon) = raw.find(':').filter(|&c| c > 0) {
        let key = raw[..colon].to_lowercase();
        let (key, regex) = match key.strip_suffix('~') {
            Some(k) => (k.to_owned(), true),
            None => (key, false),
        };
        if let Some(field) = field_of(&key) {
            return Term { field, value: raw[colon + 1..].to_owned(), regex };
        }
    }
    Term { field: Field::Text, value: raw.to_owned(), regex: false }
}

struct Parser<'a> {
    src: &'a [char],
    at: usize,
}

impl Parser<'_> {
    fn peek(&mut self) -> Option<char> {
        while self.src.get(self.at).is_some_and(|c| c.is_whitespace()) {
            self.at += 1;
        }
        self.src.get(self.at).copied()
    }

    fn parse(&mut self) -> Result<Option<Node>, String> {
        let node = self.or()?;
        match self.peek() {
            Some(c) => Err(format!("Unexpected \u{201c}{c}\u{201d}")),
            None => Ok(node),
        }
    }

    fn or(&mut self) -> Result<Option<Node>, String> {
        let mut nodes = Vec::new();
        if let Some(first) = self.and()? {
            nodes.push(first);
        }
        while self.peek() == Some('|') {
            self.at += 1;
            nodes.push(self.and()?.ok_or("Nothing to match after |")?);
        }
        Ok(match nodes.len() {
            0 => None,
            1 => nodes.pop(),
            _ => Some(Node::Or(nodes)),
        })
    }

    fn and(&mut self) -> Result<Option<Node>, String> {
        let mut nodes = Vec::new();
        loop {
            match self.peek() {
                None | Some('|') | Some(')') => break,
                Some('&') => self.at += 1,
                Some(_) => nodes.push(self.unary()?),
            }
        }
        Ok(match nodes.len() {
            0 => None,
            1 => nodes.pop(),
            _ => Some(Node::And(nodes)),
        })
    }

    fn unary(&mut self) -> Result<Node, String> {
        match self.peek() {
            Some('-') | Some('!') => {
                self.at += 1;
                Ok(Node::Not(Box::new(self.unary()?)))
            }
            Some('(') => {
                self.at += 1;
                let node = self.or()?.ok_or("Empty parentheses")?;
                if self.peek() != Some(')') {
                    return Err("Missing )".into());
                }
                self.at += 1;
                Ok(node)
            }
            next => {
                let word = self.word();
                if word.is_empty() {
                    return Err(format!("Unexpected \u{201c}{}\u{201d}", next.unwrap_or(' ')));
                }
                Ok(Node::Term(matcher(term(&word))?))
            }
        }
    }

    /// A run of characters up to whitespace or a separator, quotes removed.
    fn word(&mut self) -> String {
        let mut word = String::new();
        while let Some(&c) = self.src.get(self.at) {
            if c.is_whitespace() || matches!(c, '|' | '&' | '(' | ')') {
                break;
            }
            self.at += 1;
            if c == '"' || c == '\'' {
                while let Some(&q) = self.src.get(self.at) {
                    self.at += 1;
                    if q == c {
                        break;
                    }
                    word.push(q);
                }
                continue;
            }
            word.push(c);
        }
        word
    }
}

fn matcher(term: Term) -> Result<Matcher, String> {
    match term.field {
        Field::Level => {
            let mut levels = Vec::new();
            for name in term.value.split(',').map(|n| n.trim().to_lowercase()) {
                levels.push(level_named(&name).ok_or_else(|| format!("Unknown level \u{201c}{name}\u{201d}"))?);
            }
            Ok(Matcher::Levels(levels))
        }
        Field::Pid => Ok(Matcher::Pid(term.value.trim().parse().ok())),
        field => {
            let value = term.value.to_lowercase();
            let test = if term.regex {
                Test::Regex(RegexBuilder::new(&term.value).case_insensitive(true).build().map_err(|e| e.to_string())?)
            } else if value.is_empty() {
                Test::Empty
            } else {
                Test::Contains(value.clone())
            };
            let hash = (field == Field::Text).then(|| value.strip_prefix('#').map(str::to_owned)).flatten();
            Ok(Matcher::Text { field, test, hash })
        }
    }
}

/// "MyApp (com.example:net)" → ("MyApp", "com.example:net"); a plain tag has no subsystem.
fn tag_parts(tag: &str) -> (&str, &str) {
    match tag.find(" (") {
        Some(open) if tag.ends_with(')') => (&tag[..open], &tag[open + 2..tag.len() - 1]),
        _ => (tag, ""),
    }
}

impl Test {
    fn hit(&self, text: &str) -> bool {
        match self {
            Test::Empty => text.is_empty(),
            Test::Contains(value) => text.to_lowercase().contains(value),
            Test::Regex(re) => re.is_match(text),
        }
    }
}

impl Matcher {
    fn test(&self, line: &LogcatLine) -> bool {
        match self {
            Matcher::Levels(levels) => levels.contains(&line.level),
            Matcher::Pid(pid) => pid.is_some_and(|pid| line.pid == pid || line.tid == pid),
            Matcher::Text { field, test, hash } => match field {
                Field::Tag => test.hit(&line.tag),
                Field::Process => test.hit(tag_parts(&line.tag).0),
                Field::Subsystem => test.hit(tag_parts(&line.tag).1),
                Field::Message => test.hit(&line.message),
                _ => {
                    test.hit(&line.message)
                        || test.hit(&line.tag)
                        || hash.as_ref().is_some_and(|h| line.pid.to_string() == *h || line.tid.to_string() == *h)
                }
            },
        }
    }
}

impl Node {
    fn test(&self, line: &LogcatLine) -> bool {
        match self {
            Node::Term(m) => m.test(line),
            Node::Not(node) => !node.test(line),
            Node::And(nodes) => nodes.iter().all(|n| n.test(line)),
            Node::Or(nodes) => nodes.iter().any(|n| n.test(line)),
        }
    }
}

impl Filter {
    pub fn test(&self, line: &LogcatLine) -> bool {
        self.node.as_ref().is_none_or(|n| n.test(line))
    }

    pub fn is_empty(&self) -> bool {
        self.node.is_none()
    }
}

/// Parses and compiles a query.
pub fn compile(query: &str) -> Filter {
    let chars: Vec<char> = query.trim().chars().collect();
    match (Parser { src: &chars, at: 0 }).parse() {
        Ok(node) => Filter { node, error: None },
        Err(error) => Filter { node: None, error: Some(error) },
    }
}

/// Lines at or above `min` pass; lines logcat printed outside its format always do.
pub fn at_least(level: LogcatLevel, min: LogcatLevel) -> bool {
    level == LogcatLevel::Unknown || level >= min
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(level: LogcatLevel, tag: &str, message: &str, pid: i32) -> LogcatLine {
        LogcatLine { time: String::new(), pid, tid: pid + 1, level, tag: tag.into(), message: message.into() }
    }

    fn lines() -> Vec<LogcatLine> {
        vec![
            line(LogcatLevel::Info, "Glide", "loaded image", 100),
            line(LogcatLevel::Warn, "chatty", "uid=1000 expire 3 lines", 200),
            line(LogcatLevel::Error, "flutter", "Tile failed: two words", 300),
            line(LogcatLevel::Debug, "MyApp (com.example:net)", "request sent", 400),
            line(LogcatLevel::Unknown, "", "--------- beginning of main", 0),
        ]
    }

    /// The messages of the lines `query` keeps.
    fn kept(query: &str) -> Vec<String> {
        let filter = compile(query);
        assert_eq!(filter.error, None, "{query}");
        lines().into_iter().filter(|l| filter.test(l)).map(|l| l.message).collect()
    }

    #[test]
    fn fields_match_their_part_of_the_line_case_insensitively() {
        assert_eq!(kept("tag:glide"), ["loaded image"]);
        assert_eq!(kept("message:REQUEST"), ["request sent"]);
        assert_eq!(kept("msg:request"), ["request sent"]);
        assert_eq!(kept("pid:200"), ["uid=1000 expire 3 lines"]);
        assert_eq!(kept("pid:301"), ["Tile failed: two words"], "a thread id matches too");
        assert_eq!(kept("level:warn,e"), ["uid=1000 expire 3 lines", "Tile failed: two words"]);
        assert_eq!(kept("process:myapp"), ["request sent"]);
        assert_eq!(kept("subsystem:com.example"), ["request sent"]);
    }

    #[test]
    fn bare_words_match_the_tag_the_message_or_a_hash_pid() {
        assert_eq!(kept("flutter"), ["Tile failed: two words"]);
        assert_eq!(kept("#400"), ["request sent"]);
        assert_eq!(kept("unknown:x"), Vec::<String>::new(), "an unknown key is plain text");
    }

    #[test]
    fn negation_and_or_and_grouping_combine() {
        assert_eq!(kept("-tag:chatty level:w"), Vec::<String>::new());
        assert_eq!(kept("!tag:chatty & level:w,e"), ["Tile failed: two words"]);
        assert_eq!(kept("tag:glide|tag:flutter"), ["loaded image", "Tile failed: two words"]);
        assert_eq!(kept("(tag:glide | tag:flutter) -level:e"), ["loaded image"]);
    }

    #[test]
    fn regular_expressions_and_quotes() {
        assert_eq!(kept("message~:^tile.*words$"), ["Tile failed: two words"]);
        assert_eq!(kept("message:\"two words\""), ["Tile failed: two words"]);
        assert_eq!(kept("message:'expire 3'"), ["uid=1000 expire 3 lines"]);
        assert_eq!(kept("tag:"), ["--------- beginning of main"], "an empty value matches an empty field");
    }

    #[test]
    fn an_invalid_query_lets_everything_through_and_says_why() {
        for (query, error) in [
            ("tag:a |", "Nothing to match after |"),
            ("(tag:a", "Missing )"),
            ("()", "Empty parentheses"),
            ("tag:a )", "Unexpected \u{201c})\u{201d}"),
            ("level:loud", "Unknown level \u{201c}loud\u{201d}"),
        ] {
            let filter = compile(query);
            assert_eq!(filter.error.as_deref(), Some(error), "{query}");
            assert!(lines().iter().all(|l| filter.test(l)));
        }
        assert!(compile("message~:(").error.is_some());
        assert!(compile("   ").is_empty());
    }

    #[test]
    fn the_minimum_level_keeps_unformatted_lines() {
        assert!(at_least(LogcatLevel::Error, LogcatLevel::Warn));
        assert!(!at_least(LogcatLevel::Info, LogcatLevel::Warn));
        assert!(at_least(LogcatLevel::Unknown, LogcatLevel::Fatal));
    }
}
