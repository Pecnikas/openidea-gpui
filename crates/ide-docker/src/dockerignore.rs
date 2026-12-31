//! `.dockerignore`, by the rules of `moby/patternmatcher`, which are not Git's: a pattern starts at the root of the
//! build context (`*.log` does not reach into folders, `**/*.log` does), a match takes in everything below it, and the
//! last rule that matches decides, so `!` can bring back a file of an excluded folder.

use crate::dockerfile::{Entry, Files, Fix, Problem, Severity};
use std::ops::Range;

/// Folders looked into for files a rule leaves in.
const MAX_FOLDERS: usize = 200;

#[derive(Clone, Debug)]
pub struct Rule {
    /// The pattern with its `!`, in the source.
    pub at: Range<usize>,
    /// Without `!` and the leading `/`.
    pub pattern: String,
    /// Starts with `!`: brings files back.
    pub negated: bool,
    matcher: Matcher,
}

#[derive(Clone, Debug, Default)]
pub struct Ignore {
    pub rules: Vec<Rule>,
    /// Lines that make Docker reject the file.
    pub errors: Vec<(Range<usize>, &'static str)>,
}

#[derive(Clone, Debug)]
enum Matcher {
    Exact,
    /// `folder/**`
    Prefix(String),
    /// `**/name`
    Suffix(String),
    Glob(Glob),
}

#[derive(Clone, Debug, PartialEq)]
enum Token {
    Char(char),
    /// `?`
    One,
    /// `*`
    Star,
    /// `**/`: any folders, or none.
    Folders,
    /// `**` at the end.
    Rest,
    Class {
        negated: bool,
        ranges: Vec<(char, char)>,
    },
}

/// Longer than any path; matching takes the pattern's length for each character.
const MAX_PATTERN: usize = 4096;

/// A pattern of Go's `filepath.Match`, with `**`.
#[derive(Clone, Debug)]
pub struct Glob(Vec<Token>);

impl Glob {
    /// `None` for a pattern Go rejects (an open `[`, a `\` at the end) and one longer than any path.
    pub fn new(pattern: &str) -> Option<Self> {
        if pattern.len() > MAX_PATTERN {
            return None;
        }
        let mut tokens = Vec::new();
        let mut chars = pattern.chars().peekable();
        while let Some(c) = chars.next() {
            tokens.push(match c {
                '*' if chars.next_if_eq(&'*').is_some() => {
                    chars.next_if_eq(&'/');
                    if chars.peek().is_none() { Token::Rest } else { Token::Folders }
                }
                '*' => Token::Star,
                '?' => Token::One,
                '\\' => Token::Char(chars.next()?),
                '[' => {
                    let negated = chars.next_if_eq(&'^').is_some();
                    let mut ranges = Vec::new();
                    loop {
                        let mut low = chars.next()?;
                        if low == ']' && !ranges.is_empty() {
                            break;
                        }
                        if matches!(low, ']' | '-') {
                            return None;
                        }
                        if low == '\\' {
                            low = chars.next()?;
                        }
                        let mut high = low;
                        if chars.next_if_eq(&'-').is_some() {
                            high = chars.next().filter(|c| !matches!(c, ']' | '-'))?;
                            if high == '\\' {
                                high = chars.next()?;
                            }
                        }
                        ranges.push((low, high));
                    }
                    Token::Class { negated, ranges }
                }
                c => Token::Char(c),
            });
        }
        Some(Self(tokens))
    }

    pub fn matches(&self, path: &str) -> bool {
        // Most patterns begin with a name, which settles most paths.
        let mut path = path.chars();
        let named = self.0.iter().take_while(|t| matches!(t, Token::Char(_))).count();
        for token in &self.0[..named] {
            if path.next().map(Token::Char).as_ref() != Some(token) {
                return false;
            }
        }
        let tokens = &self.0[named..];
        // The places in the pattern reachable after each character, so many stars cost no more than one.
        let len = tokens.len();
        let mut states = vec![false; len + 1];
        // Within the folders of a `**/`, which ends only after a slash.
        let mut inside = vec![false; len];
        states[0] = true;
        skip(tokens, &mut states);
        for c in path {
            let mut next = vec![false; len + 1];
            for (i, token) in tokens.iter().enumerate() {
                if !states[i] && !inside[i] {
                    continue;
                }
                match token {
                    Token::Char(want) => next[i + 1] |= *want == c,
                    Token::One => next[i + 1] |= c != '/',
                    Token::Star => next[i] |= c != '/',
                    Token::Rest => next[i] = true,
                    Token::Folders => {
                        inside[i] = true;
                        next[i + 1] |= c == '/';
                    }
                    Token::Class { negated, ranges } => {
                        next[i + 1] |= ranges.iter().any(|(a, b)| (*a..=*b).contains(&c)) != *negated;
                    }
                }
            }
            states = next;
            skip(tokens, &mut states);
        }
        states[len]
    }
}

/// Passes the tokens that can match nothing.
fn skip(tokens: &[Token], states: &mut [bool]) {
    for (i, token) in tokens.iter().enumerate() {
        if states[i] && matches!(token, Token::Star | Token::Rest | Token::Folders) {
            states[i + 1] = true;
        }
    }
}

/// Go's `path.Clean`.
pub fn clean(path: &str) -> String {
    let rooted = path.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." if parts.last().is_some_and(|p| *p != "..") => {
                parts.pop();
            }
            ".." if rooted => {}
            part => parts.push(part),
        }
    }
    match (rooted, parts.is_empty()) {
        (true, _) => format!("/{}", parts.join("/")),
        (false, true) => ".".into(),
        (false, false) => parts.join("/"),
    }
}

pub fn parse(text: &str) -> Ignore {
    let mut ignore = Ignore::default();
    let mut offset = 0;
    for raw in text.split_inclusive('\n') {
        let start = offset;
        offset += raw.len();
        let bom = if start == 0 && raw.starts_with('\u{feff}') { 3 } else { 0 };
        let line = &raw[bom..];
        let body = line.trim();
        if line.starts_with('#') || body.is_empty() {
            continue;
        }
        let from = start + bom + (line.len() - line.trim_start().len());
        let at = from..from + body.len();
        let (negated, pattern) = body.strip_prefix('!').map_or((false, body), |p| (true, p.trim()));
        if pattern.is_empty() {
            ignore.errors.push((at, "A pattern is missing after `!`"));
            continue;
        }
        let mut pattern = clean(pattern);
        if pattern.len() > 1 && pattern.starts_with('/') {
            pattern.remove(0);
        }
        match matcher(&pattern) {
            Some(matcher) => ignore.rules.push(Rule { at, pattern, negated, matcher }),
            None => ignore.errors.push((at, "Not a valid pattern: `[` is not closed, or `\\` is at the end")),
        }
    }
    ignore
}

fn matcher(pattern: &str) -> Option<Matcher> {
    let glob = Glob::new(pattern)?;
    let plain = |tokens: &[Token]| tokens.iter().all(|t| matches!(t, Token::Char(_)));
    let special = pattern.contains(['\\', '[', ']']);
    let tokens = &glob.0;
    Some(match tokens.as_slice() {
        tokens if plain(tokens) && !special => Matcher::Exact,
        [Token::Rest] => Matcher::Suffix(String::new()),
        [Token::Folders, rest @ ..] if plain(rest) && !special => Matcher::Suffix(pattern[2..].to_owned()),
        [start @ .., Token::Rest] if plain(start) && !special => {
            Matcher::Prefix(pattern.trim_end_matches('/').trim_end_matches("**").to_owned())
        }
        _ => Matcher::Glob(glob),
    })
}

impl Rule {
    /// Whether the pattern matches `path` itself.
    pub fn matches(&self, path: &str) -> bool {
        match &self.matcher {
            Matcher::Exact => path == self.pattern,
            Matcher::Prefix(prefix) => path.starts_with(prefix.as_str()),
            Matcher::Suffix(suffix) => path.ends_with(suffix.as_str()) || suffix.strip_prefix('/') == Some(path),
            Matcher::Glob(glob) => glob.matches(path),
        }
    }

    /// Whether it matches `path` or a folder it is in.
    pub fn covers(&self, path: &str) -> bool {
        self.matches(path) || path.match_indices('/').any(|(i, _)| self.matches(&path[..i]))
    }

    /// Whether it may match something inside the folder `path`.
    fn may_reach_into(&self, path: &str) -> bool {
        let mut pattern = self.pattern.split('/');
        for part in path.split('/') {
            let Some(rule) = pattern.next() else { return true };
            if rule.contains("**") {
                return true;
            }
            if !Glob::new(rule).is_some_and(|g| g.matches(part)) {
                return false;
            }
        }
        true
    }
}

impl Ignore {
    /// The rule that keeps `path` (from the root of the context) out of the build. For a folder, only when nothing in
    /// it can be let back in.
    pub fn excluded(&self, path: &str, folder: bool) -> Option<&Rule> {
        let last = if path == "." {
            self.rules.iter().rposition(|r| !r.negated && matches!(r.pattern.as_str(), "*" | "**" | "**/*"))?
        } else {
            self.rules.iter().rposition(|r| r.covers(path)).filter(|i| !self.rules[*i].negated)?
        };
        let let_back = |r: &Rule| r.negated && (path == "." || r.may_reach_into(path));
        if (folder || path == ".") && self.rules[last..].iter().any(let_back) {
            return None;
        }
        Some(&self.rules[last])
    }
}

/// The problems of an ignore file. `project` is the files and the context folder it is for.
pub fn check(text: &str, project: Option<(&dyn Files, &str)>) -> Vec<Problem> {
    let ignore = parse(text);
    let line = |at: usize| text[..at].matches('\n').count() + 1;
    let problem = |at: &Range<usize>, severity, code, message| Problem {
        at: at.clone(),
        severity,
        code,
        message,
        fix: None,
        cause: None,
    };
    let mut found: Vec<Problem> = Vec::new();
    for (at, message) in &ignore.errors {
        found.push(problem(at, Severity::Error, "ignore-pattern", (*message).to_owned()));
    }
    for (i, rule) in ignore.rules.iter().enumerate() {
        let written = &text[rule.at.clone()];
        if let Some(comment) = written.find(" #") {
            let at = rule.at.start + written[..comment].trim_end().len()..rule.at.end;
            let message = "A comment needs a line of its own: here it is part of the pattern".to_owned();
            let fix = Fix { title: "Remove the comment".into(), at: at.clone(), text: String::new() };
            found.push(Problem { fix: Some(fix), ..problem(&at, Severity::Warning, "trailing-comment", message) });
            continue;
        }
        let literal = !rule.pattern.contains(['*', '?', '[', '\\']);
        let same = |r: &&Rule| r.negated == rule.negated;
        let covers = |r: &&Rule| r.pattern == rule.pattern || (literal && r.covers(&rule.pattern));
        let before = ignore.rules[..i].iter().rev().take_while(same).find(covers);
        let after = || {
            let mut later = ignore.rules[i + 1..].iter().take_while(same);
            later.find(|r| r.pattern != rule.pattern && covers(r))
        };
        if let Some(other) = before.or_else(after) {
            let n = line(other.at.start);
            let message = match other.pattern == rule.pattern {
                true => format!("Repeats line {n}"),
                false => format!("`{}` on line {n} already covers it", other.pattern),
            };
            found.push(problem(&rule.at, Severity::Weak, "useless-rule", message));
            continue;
        }
        let Some((files, context)) = project.filter(|_| !rule.negated) else { continue };
        if let Some((folder, _)) = rule.pattern.rsplit_once('/').filter(|_| literal) {
            if files.entry(&clean(&format!("{context}/{folder}"))).is_none() {
                let message = format!("There is no folder `{folder}` in the build context");
                found.push(problem(&rule.at, Severity::Weak, "missing-folder", message));
            }
        } else if !rule.pattern.contains('/')
            && !rule.pattern.contains("**")
            && let Some(kept) = deeper(files, context, rule, &ignore)
        {
            let text = format!("**/{}", rule.pattern);
            let message = format!(
                "Takes only what is at the top of the build context: `{kept}` stays in. Write `{text}` for every folder"
            );
            let fix = Fix { title: format!("Change to `{text}`"), at: rule.at.clone(), text };
            found.push(Problem { fix: Some(fix), ..problem(&rule.at, Severity::Weak, "top-only", message) });
        }
    }
    found.sort_by_key(|p| p.at.start);
    found
}

/// Something below the top folder with a name `rule` matches that still gets into the build.
fn deeper(files: &dyn Files, context: &str, rule: &Rule, ignore: &Ignore) -> Option<String> {
    let mut folders = std::collections::VecDeque::from([(String::new(), 0)]);
    let mut seen = 0;
    while let Some((folder, depth)) = folders.pop_front() {
        seen += 1;
        if seen > MAX_FOLDERS {
            return None;
        }
        for (name, entry) in files.list(&clean(&format!("{context}/{folder}"))) {
            let path = if folder.is_empty() { name.clone() } else { format!("{folder}/{name}") };
            if ignore.excluded(&path, entry == Entry::Folder).is_some() || name == ".git" {
                continue;
            }
            if depth > 0 && rule.matches(&name) {
                return Some(path);
            }
            if entry == Entry::Folder && depth < 2 {
                folders.push_back((path, depth + 1));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn excluded(rules: &str, path: &str) -> bool {
        parse(rules).excluded(path, false).is_some()
    }

    #[test]
    fn patterns_start_at_the_context_root() {
        assert!(excluded("*.log", "a.log"));
        assert!(!excluded("*.log", "logs/a.log"));
        assert!(excluded("**/*.log", "logs/x/a.log"));
        assert!(excluded("**/*.log", "a.log"));
        assert!(excluded("/target", "target/debug/app"));
        assert!(!excluded("node_modules", "web/node_modules/x"));
        assert!(excluded("**/node_modules", "web/node_modules/x"));
    }

    #[test]
    fn the_last_match_decides() {
        assert!(!excluded("docs\n!docs/README.md", "docs/README.md"));
        assert!(excluded("!docs/README.md\ndocs", "docs/README.md"));
        assert!(excluded("*\n!src\nsrc/gen", "src/gen/a"));
        assert!(!excluded("*\n!src", "src/a"));
    }

    #[test]
    fn a_folder_with_something_let_back_is_not_excluded() {
        let ignore = parse("*\n!app/src");
        assert!(ignore.excluded("app", true).is_none());
        assert!(ignore.excluded("web", true).is_some());
        assert!(ignore.excluded(".", true).is_none());
        assert!(parse("*").excluded(".", true).is_some());
        assert!(parse("dist\n!**/keep").excluded("dist", true).is_none());
    }

    #[test]
    fn comments_spaces_and_errors() {
        let ignore = parse("# note\n  a.txt  \n ! b\n\n!\n[a\n./c/../d/\n");
        assert_eq!(
            ignore.rules.iter().map(|r| (r.pattern.as_str(), r.negated)).collect::<Vec<_>>(),
            [("a.txt", false), ("b", true), ("d", false)]
        );
        assert_eq!(ignore.errors.len(), 2);
    }

    #[test]
    fn problems() {
        let dir = tempfile::tempdir().unwrap();
        for folder in ["web/node_modules", "node_modules", "docs"] {
            std::fs::create_dir_all(dir.path().join(folder)).unwrap();
        }
        let files = crate::dockerfile::DiskFiles { root: dir.path().to_owned() };
        let found = |text: &str| -> Vec<(usize, &'static str)> {
            let line = |at: usize| text[..at].matches('\n').count() + 1;
            check(text, Some((&files, "."))).iter().map(|p| (line(p.at.start), p.code)).collect()
        };
        assert_eq!(found("**/node_modules\n.git\n*.log\ndocs/*.md\n!docs/a.md\ntarget\n"), []);
        assert_eq!(found("node_modules\n"), [(1, "top-only")]);
        assert_eq!(found("node_modules\nweb\n"), []);
        assert_eq!(found("a\nb\na/x\nold/x\n"), [(3, "useless-rule"), (4, "missing-folder")]);
        assert_eq!(found("*.md\n!a.md\n*.md\n!a.md\n!a.md\n"), [(5, "useless-rule")]);
        assert_eq!(found("a # b\n[x\n"), [(1, "trailing-comment"), (2, "ignore-pattern")]);
    }

    #[test]
    fn globs() {
        let matches = |p: &str, s: &str| Glob::new(p).unwrap().matches(s);
        assert!(matches("a?c", "abc") && !matches("a?c", "a/c"));
        assert!(matches("[a-c]x", "bx") && !matches("[^a-c]x", "bx"));
        assert!(matches("a/**/b*", "a/b1") && matches("a/**/b*", "a/x/y/b1") && !matches("a/**/b*", "a/xb1"));
        assert!(matches("\\*", "*") && !matches("\\*", "a"));
    }
}
