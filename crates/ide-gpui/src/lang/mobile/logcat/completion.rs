//! Completion in the Logcat filter: its keys (`tag:`, `package:`, `line:`, …), and the values seen in the lines kept.

use super::query::{Lookup, package_of, tag_parts};
use ide_android::LogcatLine;
use std::collections::HashSet;
use std::ops::Range;

/// What one suggestion shows, and what it writes over `range` (bytes) of the query.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Suggestion {
    pub label: String,
    pub detail: String,
    pub insert: String,
    /// A key (`tag:`): its values are suggested next.
    pub key: bool,
    pub range: Range<usize>,
    /// Where the typed text is in the label (bytes), to mark it.
    pub typed: Range<usize>,
}

const KEYS: [(&str, &str); 10] = [
    ("tag:", "Log tag"),
    ("package:", "App package or mine"),
    ("line:", "Whole log line"),
    ("message:", "Log message"),
    ("level:", "Minimum or exact level"),
    ("process:", "Process name"),
    ("subsystem:", "iOS subsystem"),
    ("pid:", "Process or thread id"),
    ("age:", "Recent window (e.g. 5m)"),
    ("is:", "crash or stacktrace"),
];
const LEVELS: [&str; 6] = ["verbose", "debug", "info", "warn", "error", "fatal"];
const KINDS: [&str; 2] = ["crash", "stacktrace"];
const AGES: [&str; 6] = ["30s", "1m", "5m", "15m", "1h", "1d"];
/// Values offered of those the lines have, the most recent first.
const MAX_VALUES: usize = 50;

/// Keys that match text: `key~:` takes a regular expression.
const TEXT_KEYS: [&str; 6] = ["tag:", "package:", "line:", "message:", "process:", "subsystem:"];

/// Where `typed` (lower case) is in `label`.
fn typed_in(label: &str, typed: &str) -> Range<usize> {
    let lower = label.to_lowercase();
    // Lower case of another length: the offsets would not be those of the label.
    let at = lower.find(typed).filter(|_| !typed.is_empty() && lower.len() == label.len());
    at.filter(|at| label.get(*at..at + typed.len()).is_some()).map_or(0..0, |at| at..at + typed.len())
}

fn is_operator(c: char) -> bool {
    c.is_whitespace() || "()|&".contains(c)
}

fn quoted(value: &str) -> String {
    if !value.contains(|c| is_operator(c) || c == '"' || c == '\'') {
        return value.to_owned();
    }
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

/// The word that ends at `caret`; `None` inside a quoted phrase, unless it is the value of a key.
fn word_at(query: &str, caret: usize) -> Option<Range<usize>> {
    let (mut quote, mut start, mut colon) = (None, 0, false);
    let mut chars = query[..caret].char_indices();
    while let Some((at, c)) = chars.next() {
        match quote {
            Some(_) if c == '\\' => {
                chars.next();
            }
            Some(q) => quote = (c != q).then_some(q),
            None if c == '"' || c == '\'' => quote = Some(c),
            None if is_operator(c) => (start, colon) = (at + c.len_utf8(), false),
            None => colon |= c == ':',
        }
    }
    if quote.is_some() && !colon {
        return None;
    }
    if query[start..caret].starts_with(['-', '!']) {
        start += 1;
    }
    Some(start..caret)
}

fn recent<'a>(lines: impl Iterator<Item = &'a LogcatLine>, value: impl Fn(&'a LogcatLine) -> &'a str) -> Vec<&'a str> {
    let mut seen = HashSet::new();
    lines.map(value).filter(|v| !v.is_empty() && seen.insert(*v)).take(MAX_VALUES).collect()
}

/// The suggestions at `caret` (a byte offset) of `query`; `lines` come newest first. Without `explicit` (Ctrl+Space)
/// nothing is suggested for an empty word, nor once a value is written in full.
pub fn suggest<'a>(
    query: &str,
    caret: usize,
    lines: impl Iterator<Item = &'a LogcatLine>,
    lookup: &Lookup<'a>,
    explicit: bool,
) -> Vec<Suggestion> {
    let Some(word) = word_at(query, caret) else { return Vec::new() };
    let text = &query[word.clone()];
    let Some(colon) = text.find(':') else {
        let prefix = text.to_lowercase();
        let sign = query[..word.start].chars().next_back().filter(|c| matches!(c, '-' | '!'));
        if prefix.is_empty() && sign.is_none() && !explicit {
            return Vec::new();
        }
        let suggestion = |label: String, insert: String, detail: &str| Suggestion {
            typed: typed_in(&label, &prefix),
            label,
            detail: crate::app::locale::text(detail).to_string(),
            insert,
            key: true,
            range: word.clone(),
        };
        let keys = KEYS.iter().filter(|(key, _)| key.starts_with(&prefix));
        return keys
            .flat_map(|(key, detail)| {
                let mut forms = vec![(*key).to_owned()];
                // What is typed narrows the list: only then are the other forms of a key in it.
                if !prefix.is_empty() && TEXT_KEYS.contains(key) {
                    forms.push(key.replace(':', "~:"));
                }
                let mut found: Vec<_> = match sign {
                    Some(sign) => forms.iter().map(|f| suggestion(format!("{sign}{f}"), f.clone(), detail)).collect(),
                    None => forms.iter().map(|f| suggestion(f.clone(), f.clone(), detail)).collect(),
                };
                if sign.is_none() && !prefix.is_empty() {
                    found.extend(forms.iter().map(|f| suggestion(format!("-{f}"), format!("-{f}"), detail)));
                }
                found
            })
            .collect();
    };
    let field = text[..colon].to_lowercase();
    let field = field.strip_suffix('~').unwrap_or(&field);
    let mut raw = &text[colon + 1..];
    let mut mine = String::new();
    // The values known beforehand are matched from their start, those of the lines anywhere.
    let (values, anywhere) = match field {
        "level" => {
            // The last one of a list: `level:warn,e`.
            raw = raw.rsplit(',').next().unwrap_or(raw);
            (LEVELS.to_vec(), false)
        }
        "is" => (KINDS.to_vec(), false),
        "age" => (AGES.to_vec(), false),
        "package" => {
            mine = lookup.mine.join(", ");
            let own = (!mine.is_empty()).then_some("mine");
            let seen = recent(lines, |l| package_of(l.pid, lookup).unwrap_or_default());
            (own.into_iter().chain(seen).collect(), true)
        }
        "tag" => (recent(lines, |l| l.tag.as_str()), true),
        "process" => (recent(lines, |l| tag_parts(&l.tag).0), true),
        "subsystem" => (recent(lines, |l| tag_parts(&l.tag).1), true),
        _ => return Vec::new(),
    };
    let typed = raw.strip_prefix(['"', '\'']).unwrap_or(raw).to_lowercase();
    let range = caret - raw.len()..caret;
    let mut found: Vec<_> = values
        .into_iter()
        .filter(|v| {
            let v = v.to_lowercase();
            v.starts_with(&typed) || anywhere && v.contains(&typed)
        })
        .map(|v| Suggestion {
            label: v.to_owned(),
            detail: if v == "mine" { mine.clone() } else { String::new() },
            insert: quoted(v),
            key: false,
            range: range.clone(),
            typed: typed_in(v, &typed),
        })
        .collect();
    // Enter then applies the filter instead of completing it.
    if !explicit && found.iter().any(|s| s.insert.to_lowercase() == raw.to_lowercase()) {
        return Vec::new();
    }
    found.sort_by_key(|s| !s.label.to_lowercase().starts_with(&typed));
    found
}

/// `query` with the suggestion written into it, and the caret after it. A value gets a space for the next term.
pub fn apply(query: &str, item: &Suggestion) -> (String, usize) {
    let (before, after) = (&query[..item.range.start], &query[item.range.end..]);
    let space = if !item.key && !after.starts_with(char::is_whitespace) { " " } else { "" };
    let done = format!("{before}{}{space}", item.insert);
    let caret = done.len();
    (done + after, caret)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::prelude::v1::test;

    fn found(query: &str, explicit: bool) -> Vec<Suggestion> {
        let line = |tag: &str, pid| LogcatLine {
            time: "11-04 12:52:39.123".into(),
            pid,
            tid: 1,
            level: ide_android::LogcatLevel::Info,
            tag: tag.into(),
            message: "ok".into(),
        };
        let lines = [
            line("ActivityManager", 1),
            line("Glide", 2),
            line("My Custom Tag", 3),
            line("Glide", 1),
            line("MyApp (com.apple.net:http)", 9),
        ];
        let names = [(1, "com.example.app"), (2, "com.example.app:remote"), (3, "com.other.pkg")];
        let processes: HashMap<_, _> = names.map(|(pid, name)| (pid, name.to_owned())).into();
        let mine = ["com.example.app".to_owned()];
        let lookup = Lookup { processes: Some(&processes), mine: &mine, now: None };
        suggest(query, query.len(), lines.iter().rev(), &lookup, explicit)
    }

    fn labels(query: &str) -> Vec<String> {
        found(query, false).into_iter().map(|s| s.label).collect()
    }

    #[test]
    fn keys_are_suggested_by_their_prefix() {
        assert!(labels("").is_empty());
        assert_eq!(found("", true).len(), KEYS.len());
        assert_eq!(labels("ta"), ["tag:", "tag~:", "-tag:", "-tag~:"]);
        assert_eq!(labels("lev"), ["level:", "-level:"], "a level is no text");
        assert_eq!(labels("level:error pa")[0], "package:");
        assert!(labels("\"tag").is_empty(), "a phrase");
        assert_eq!(apply("ta", &found("ta", false)[0]), ("tag:".to_owned(), 4));
    }

    #[test]
    fn a_negated_key_is_completed_after_its_sign_and_the_typed_text_is_marked() {
        let items = found("-li", false);
        assert_eq!(items.iter().map(|s| s.label.as_str()).collect::<Vec<_>>(), ["-line:", "-line~:"]);
        assert_eq!(items[0].typed, 1..3);
        assert_eq!(apply("-li", &items[1]), ("-line~:".to_owned(), 7));
        assert_eq!(labels("!li"), ["!line:", "!line~:"]);
        assert!(labels("-").contains(&"-package:".to_owned()));
        let item = found("pack", false).into_iter().find(|s| s.label == "-package~:").unwrap();
        assert_eq!(apply("pack", &item), ("-package~:".to_owned(), 10));
        assert_eq!(found("tag:custom", false)[0].typed, 3..9);
        assert_eq!(found("tag:", false)[0].typed, 0..0);
    }

    #[test]
    fn values_are_those_of_the_lines_the_most_recent_first() {
        assert_eq!(labels("tag:"), ["MyApp (com.apple.net:http)", "Glide", "My Custom Tag", "ActivityManager"]);
        let items = found("tag:cust", false);
        assert_eq!(apply("tag:cust", &items[0]), ("tag:\"My Custom Tag\" ".to_owned(), 20));
        assert_eq!(labels("tag:\"my c"), ["My Custom Tag"]);
        assert!(labels("tag:glide").is_empty(), "written in full");
        assert_eq!(found("tag:glide", true).len(), 1);
        assert_eq!(labels("package:"), ["mine", "com.example.app", "com.other.pkg"]);
        assert_eq!(found("package:", false)[0].detail, "com.example.app");
        assert_eq!(labels("subsystem:net"), ["com.apple.net:http"]);
    }

    #[test]
    fn known_values_are_suggested_by_their_start() {
        assert_eq!(labels("level:warn,e"), ["error"]);
        assert_eq!(apply("level:warn,e", &found("level:warn,e", false)[0]), ("level:warn,error ".to_owned(), 17));
        assert_eq!(labels("is:"), KINDS);
        assert_eq!(labels("age:1"), ["1m", "15m", "1h", "1d"]);
    }
}
