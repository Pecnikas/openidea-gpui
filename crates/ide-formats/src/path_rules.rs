//! `.gitignore` and `CODEOWNERS` as the editor reads them: rules with their places, rules that change nothing, and
//! which files a rule takes. Pure functions; the files come from the caller.

use ide_docker::dockerignore::Glob;
use std::collections::BTreeSet;
use std::ops::Range;

pub type Span = Range<usize>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The rules of Git, which most ignore files share.
    Ignore,
    /// GitHub's and GitLab's `CODEOWNERS`.
    Owners,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Weak,
    Warning,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub at: Span,
    pub severity: Severity,
    pub code: &'static str,
    pub message: String,
    /// What replaces `at`; with an empty text the whole line goes.
    pub fix: Option<(String, String)>,
}

#[derive(Clone, Debug)]
pub struct Rule {
    /// The pattern, `!` included.
    pub at: Span,
    pub pattern: String,
    /// From 0.
    pub line: usize,
    /// Starts with `!`.
    pub negated: bool,
    pub owners: Vec<(String, Span)>,
    /// The GitLab section it is in.
    section: usize,
    glob: Pattern,
    /// `folder/*` of `CODEOWNERS`, which leaves out what is in the folders below.
    direct: bool,
}

#[derive(Clone, Debug)]
pub struct Rules {
    pub kind: Kind,
    pub rules: Vec<Rule>,
    errors: Vec<Problem>,
}

/// A character no pattern holds: only a wildcard matches it.
const ANY: char = '\u{2603}';

/// Git's reading of a pattern: one without a slash inside is looked for in every folder.
#[derive(Clone, Debug)]
struct Pattern {
    glob: Glob,
    only_folders: bool,
}

impl Pattern {
    fn new(pattern: &str) -> Option<Self> {
        let body = pattern.strip_prefix('!').unwrap_or(pattern);
        let path = body.strip_suffix('/').unwrap_or(body);
        let anchored = path.contains('/');
        let path = path.strip_prefix('/').unwrap_or(path);
        if path.is_empty() {
            return None;
        }
        // Only `**` between slashes reaches across folders.
        let parts = path.split('/').map(|part| if part == "**" { part.to_owned() } else { single_stars(part) });
        let path = parts.collect::<Vec<_>>().join("/").replace("[!", "[^");
        let glob = Glob::new(&if anchored { path } else { format!("**/{path}") })?;
        Some(Self { glob, only_folders: body.ends_with('/') })
    }

    fn matches(&self, path: &str, folder: bool) -> bool {
        (folder || !self.only_folders) && self.glob.matches(path)
    }

    /// Whether it matches `path` or a folder it is in.
    fn covers(&self, path: &str, folder: bool) -> bool {
        self.matches(path, folder) || path.match_indices('/').any(|(i, _)| self.matches(&path[..i], true))
    }
}

fn single_stars(part: &str) -> String {
    let mut out = String::new();
    for c in part.chars() {
        if c != '*' || !out.ends_with('*') || out.ends_with("\\*") {
            out.push(c);
        }
    }
    out
}

fn problem(at: Span, severity: Severity, code: &'static str, message: impl Into<String>) -> Problem {
    Problem { at, severity, code, message: message.into(), fix: None }
}

pub fn parse(kind: Kind, text: &str) -> Rules {
    let mut out = Rules { kind, rules: Vec::new(), errors: Vec::new() };
    let (mut offset, mut section) = (0, 0);
    for (number, raw) in text.split_inclusive('\n').enumerate() {
        let start = offset;
        offset += raw.len();
        let line = raw.trim_end_matches(['\n', '\r']);
        let line = if number == 0 { line.trim_start_matches('\u{feff}') } else { line };
        let start = start + if number == 0 && raw.starts_with('\u{feff}') { 3 } else { 0 };
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        if kind == Kind::Owners {
            let lead = line.len() - line.trim_start().len();
            let body = &line[lead..];
            if body.starts_with('#') {
                continue;
            }
            if body.starts_with('[') || body.starts_with("^[") {
                section += 1;
                continue;
            }
            out.owners_line(body, start + lead, number, section);
        } else {
            out.ignore_line(line, start, number);
        }
    }
    out
}

/// The end of the pattern at the start of `s`: the first blank that is not escaped.
fn pattern_end(s: &str) -> usize {
    let mut escaped = false;
    for (i, c) in s.char_indices() {
        if !escaped && c.is_whitespace() {
            return i;
        }
        escaped = c == '\\' && !escaped;
    }
    s.len()
}

impl Rules {
    fn push(&mut self, pattern: &str, at: Span, line: usize, section: usize) -> Option<&mut Rule> {
        let Some(glob) = Pattern::new(pattern) else {
            self.errors.push(problem(
                at,
                Severity::Warning,
                "invalid-pattern",
                "Not a valid pattern, so it matches nothing",
            ));
            return None;
        };
        let direct = self.kind == Kind::Owners && pattern.ends_with("/*");
        let negated = pattern.starts_with('!');
        self.rules.push(Rule {
            at,
            pattern: pattern.to_owned(),
            line,
            negated,
            owners: Vec::new(),
            section,
            glob,
            direct,
        });
        self.rules.last_mut()
    }

    fn ignore_line(&mut self, line: &str, start: usize, number: usize) {
        // Git drops blanks at the end unless the last one is escaped.
        let mut pattern = line.trim_end_matches(' ');
        let slashes = pattern.len() - pattern.trim_end_matches('\\').len();
        if slashes % 2 == 1 && pattern.len() < line.len() {
            pattern = &line[..pattern.len() + 1];
        }
        let at = start..start + pattern.len();
        let body = pattern.strip_prefix('!').unwrap_or(pattern);
        let body_at = at.end - body.len();
        if let Some(i) = body.find(" #").filter(|i| !body[..*i].ends_with('\\')) {
            let kept = body[..i].trim_end();
            self.errors.push(Problem {
                fix: Some(("Remove the comment".into(), String::new())),
                ..problem(
                    body_at + kept.len()..at.end,
                    Severity::Warning,
                    "trailing-comment",
                    "A comment needs a line of its own: here it is part of the pattern",
                )
            });
            return;
        }
        if body.starts_with("./") || body.starts_with("../") {
            let fix = body.strip_prefix('.').filter(|b| b.starts_with('/'));
            self.errors.push(Problem {
                fix: fix.map(|f| (format!("Change to `{f}`"), f.to_owned())),
                ..problem(
                    body_at..at.end,
                    Severity::Warning,
                    "relative-pattern",
                    "Matches nothing: a pattern is already relative to this folder, and cannot leave it",
                )
            });
            return;
        }
        let separator = body.match_indices('\\').any(|(i, _)| body[i + 1..].starts_with(|c: char| c.is_alphanumeric()));
        if separator {
            let fixed = body.replace('\\', "/");
            self.errors.push(Problem {
                fix: Some((format!("Change to `{fixed}`"), fixed)),
                ..problem(
                    body_at..at.end,
                    Severity::Warning,
                    "backslash",
                    "Folders are separated by `/`, on Windows too",
                )
            });
            return;
        }
        self.push(pattern, at, number, 0);
    }

    fn owners_line(&mut self, body: &str, start: usize, number: usize, section: usize) {
        let end = pattern_end(body);
        let pattern = &body[..end];
        let at = start..start + end;
        if pattern.starts_with('!') {
            let message =
                "`!` does not work in CODEOWNERS. To leave files without an owner, repeat the path without one";
            self.errors.push(problem(at, Severity::Error, "owners-negation", message));
            return;
        }
        let Some(rule) = self.push(pattern, at, number, section) else { return };
        let mut wrong = Vec::new();
        let mut from = end;
        for word in body[end..].split_whitespace() {
            from += body[from..].find(word).unwrap_or(0);
            if word.starts_with('#') {
                break;
            }
            let span = start + from..start + from + word.len();
            from += word.len();
            let name = word.strip_prefix('@');
            if name.map_or(!word.contains('@'), |n| n.is_empty() || n.ends_with('/')) {
                let message =
                    format!("`{word}` is not an owner: it is `@user`, `@organization/team` or an email address");
                wrong.push(problem(span, Severity::Error, "owner", message));
            } else {
                rule.owners.push((word.to_owned(), span));
            }
        }
        self.errors.extend(wrong);
    }

    /// Problems that follow from the text alone.
    pub fn problems(&self) -> Vec<Problem> {
        let mut found = self.errors.clone();
        for (i, rule) in self.rules.iter().enumerate() {
            found.extend(match self.kind {
                Kind::Ignore => self.useless_ignore(i, rule),
                Kind::Owners => self.overridden_owners(i, rule),
            });
        }
        found.sort_by_key(|p| p.at.start);
        found
    }

    fn useless_ignore(&self, i: usize, rule: &Rule) -> Option<Problem> {
        let gone = |message: String| {
            let fix = Some(("Remove the rule".to_owned(), String::new()));
            Some(Problem { fix, ..problem(rule.at.clone(), Severity::Weak, "useless-rule", message) })
        };
        if rule.negated
            && let Some((folder, by)) = self.closed_folder(rule)
        {
            let message = format!(
                "Git does not look into `{folder}/`, which `{}` on line {} ignores. Ignore `{folder}/*` instead",
                by.pattern,
                by.line + 1
            );
            return Some(problem(rule.at.clone(), Severity::Warning, "closed-folder", message));
        }
        // Up to the nearest rule of the other kind, in both directions, the order does not matter.
        let same = |r: &&(usize, &Rule)| r.1.negated == rule.negated;
        let numbered: Vec<(usize, &Rule)> = self.rules.iter().enumerate().collect();
        let own = rule.samples();
        let before = numbered[..i].iter().rev().take_while(same);
        if let Some((_, other)) = before.clone().find(|(_, r)| r.covers(rule, own.as_deref())) {
            let repeat = other.pattern == rule.pattern;
            let line = other.line + 1;
            return gone(match repeat {
                true => format!("Repeats line {line}"),
                false => format!("`{}` on line {line} already covers it", other.pattern),
            });
        }
        let after = numbered[i + 1..].iter().take_while(same);
        let (_, other) =
            after.clone().find(|(_, r)| r.covers(rule, own.as_deref()) && !rule.covers(r, r.samples().as_deref()))?;
        gone(format!("`{}` on line {} already covers it", other.pattern, other.line + 1))
    }

    /// The ignored folder a `!` rule points into: Git never opens it, so the rule has no effect.
    fn closed_folder(&self, rule: &Rule) -> Option<(String, &Rule)> {
        let pattern = rule.pattern[1..].trim_start_matches('/');
        let parts: Vec<&str> = pattern.trim_end_matches('/').split('/').collect();
        let literal = parts[..parts.len() - 1].iter().take_while(|p| !has_wildcard(p)).count();
        (1..=literal).find_map(|n| {
            let folder = parts[..n].join("/");
            let last = self.rules.iter().rfind(|r| r.glob.matches(&folder, true))?;
            (!last.negated).then_some((folder, last))
        })
    }

    fn overridden_owners(&self, i: usize, rule: &Rule) -> Option<Problem> {
        let own = rule.samples();
        let later = self.rules[i + 1..]
            .iter()
            .filter(|r| r.section == rule.section)
            .find(|r| r.covers(rule, own.as_deref()))?;
        let message = format!(
            "`{}` on line {} takes the same files, and the last match counts: these owners are never asked",
            later.pattern,
            later.line + 1
        );
        Some(problem(rule.at.clone(), Severity::Warning, "overridden-owners", message))
    }

    /// The rules that match none of `files`, sorted paths from the folder the rules apply to. Stops when `cancelled`.
    pub fn unmatched(&self, files: &[String], cancelled: &dyn Fn() -> bool) -> Vec<&Rule> {
        let mut found = Vec::new();
        for rule in &self.rules {
            if cancelled() {
                return Vec::new();
            }
            if !rule.candidates(files).iter().any(|f| rule.takes(f)) {
                found.push(rule);
            }
        }
        found
    }

    pub fn rule_at(&self, at: usize) -> Option<&Rule> {
        self.rules.iter().find(|r| r.at.start <= at && at <= r.at.end)
    }

    /// The owners named in the file, for completion.
    pub fn owners(&self) -> BTreeSet<&str> {
        self.rules.iter().flat_map(|r| r.owners.iter().map(|(o, _)| o.as_str())).collect()
    }
}

fn has_wildcard(pattern: &str) -> bool {
    pattern.contains(['*', '?', '[', '\\'])
}

impl Rule {
    /// Whether the rule's pattern takes the file `path`, by its name or a folder it is in.
    pub fn takes(&self, path: &str) -> bool {
        self.matches(path, false)
    }

    /// Whether the pattern takes the file or folder `path` by its own name.
    pub fn is_match(&self, path: &str, folder: bool) -> bool {
        self.glob.matches(path, folder)
    }

    /// The path the pattern names, when it has no wildcards and starts at the top.
    pub fn literal(&self) -> Option<&str> {
        let path = self.body().trim_end_matches('/');
        (path.contains('/') && !has_wildcard(path)).then(|| path.trim_start_matches('/'))
    }

    fn matches(&self, path: &str, folder: bool) -> bool {
        // `!folder/` brings back the folder, and leaves what is in it to the other rules.
        if self.direct || self.negated { self.glob.matches(path, folder) } else { self.glob.covers(path, folder) }
    }

    fn body(&self) -> &str {
        self.pattern.strip_prefix('!').unwrap_or(&self.pattern)
    }

    /// The part of `files` (sorted) that can match: what starts with the pattern's own folders.
    fn candidates<'a>(&self, files: &'a [String]) -> &'a [String] {
        let body = self.body();
        let anchored = body.trim_end_matches('/').contains('/');
        let path = body.trim_start_matches('/');
        let literal = path.split(['*', '?', '[', '\\']).next().unwrap_or("").trim_end_matches('/');
        if !anchored || literal.is_empty() {
            return files;
        }
        let from = files.partition_point(|f| f.as_str() < literal);
        let len = files[from..].partition_point(|f| f.starts_with(literal));
        &files[from..from + len]
    }

    /// Whether everything `other` takes, by its samples, is taken by this rule too. `false` when it cannot be told.
    fn covers(&self, other: &Self, samples: Option<&[String]>) -> bool {
        if self.body() == other.body() {
            return true;
        }
        let folder = other.body().ends_with('/');
        samples.is_some_and(|s| s.iter().all(|path| self.matches(path, folder)))
    }

    /// Paths that stand for all the pattern takes, with [`ANY`] where a wildcard was: a rule that matches them all
    /// does it with wildcards of its own.
    fn samples(&self) -> Option<Vec<String>> {
        let body = self.body();
        if body.contains(['[', '\\']) {
            return None;
        }
        let anchored = body.trim_end_matches('/').contains('/');
        let path = body.trim_matches('/');
        let any = ANY.to_string();
        let mut samples = vec![String::new()];
        let mut rest = path;
        while let Some(c) = rest.chars().next() {
            let (len, forms) = if rest.starts_with("**/") {
                (3, vec![String::new(), format!("{any}/"), format!("{any}/{any}/")])
            } else if rest.starts_with("**") {
                (2, vec![any.clone(), format!("{any}/{any}")])
            } else if c == '*' {
                (1, vec![String::new(), any.clone(), format!("{any}.{any}")])
            } else if c == '?' {
                (1, vec![any.clone()])
            } else {
                (c.len_utf8(), vec![c.to_string()])
            };
            samples = samples.iter().flat_map(|s| forms.iter().map(move |f| format!("{s}{f}"))).collect();
            if samples.len() > 256 {
                return None;
            }
            rest = &rest[len..];
        }
        if !anchored {
            let deeper = samples.iter().flat_map(|s| [format!("{any}/{s}"), format!("{any}/{any}/{s}")]);
            samples = deeper.chain(samples.iter().cloned()).collect();
        }
        samples.retain(|s| s.split('/').all(|part| !part.is_empty()));
        Some(samples)
    }
}

/// The path being written at `at`: the folder whose names complete it, and the range of the name.
pub fn path_at(kind: Kind, text: &str, at: usize) -> Option<(String, Span)> {
    let start = text.get(..at)?.rfind('\n').map_or(0, |i| i + 1);
    let line = &text[start..at];
    if line.trim_start().starts_with('#') || (kind == Kind::Owners && pattern_end(line) < line.len()) {
        return None;
    }
    let path = line.trim_start().strip_prefix('!').unwrap_or(line.trim_start());
    let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
    if has_wildcard(folder) || name.contains(['*', '?', '[']) {
        return None;
    }
    let rest = &text[at..];
    let end = rest.find(|c: char| c.is_whitespace() || c == '/').unwrap_or(rest.len());
    let folder = folder.trim_start_matches('/');
    Some((if folder.is_empty() { ".".into() } else { folder.to_owned() }, at - name.len()..at + end))
}

/// The start of the owner being written at `at`.
pub fn owner_at(text: &str, at: usize) -> Option<Span> {
    let start = text.get(..at)?.rfind('\n').map_or(0, |i| i + 1);
    let line = &text[start..at];
    if line.trim_start().starts_with('#') || pattern_end(line.trim_start()) == line.trim_start().len() {
        return None;
    }
    let from = line.rfind(char::is_whitespace)? + 1;
    let rest = &text[at..];
    Some(start + from..at + rest.find(char::is_whitespace).unwrap_or(rest.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn problems(kind: Kind, text: &str) -> Vec<(usize, &'static str)> {
        let line = |at: usize| text[..at].matches('\n').count() + 1;
        parse(kind, text).problems().into_iter().map(|p| (line(p.at.start), p.code)).collect()
    }

    fn ignore(text: &str) -> Vec<(usize, &'static str)> {
        problems(Kind::Ignore, text)
    }

    #[test]
    fn usual_files_have_no_problems() {
        let usual = "# Logs\nlogs\n*.log\nnpm-debug.log?\n\nnode_modules/\n/dist\n.env\n.env.*\n!.env.example\nbuild/*\n\
                     !build/keep.txt\n.vscode/*\n!.vscode/settings.json\n*.sw[op]\n\\#x#\nfoo\\ \ntarget/\n**/*.rs.bk\n";
        assert_eq!(ignore(usual), []);
    }

    #[test]
    fn repeated_and_covered_rules() {
        assert_eq!(ignore("a\nb\na\n"), [(3, "useless-rule")]);
        assert_eq!(ignore("*.log\ndebug.log\nlogs/x.log\n"), [(2, "useless-rule"), (3, "useless-rule")]);
        assert_eq!(ignore("/logs/app.txt\nlogs/\n"), [(1, "useless-rule")]);
        assert_eq!(ignore("logs/*.log\nlogs\n"), [(1, "useless-rule")]);
        // The rule between them makes the second one needed.
        assert_eq!(ignore("*.log\n!keep.log\nsub/keep.log\n"), []);
        // Not the same files.
        assert_eq!(ignore("/dist\ndist\n"), [(1, "useless-rule")]);
        assert_eq!(ignore("dist/\ndist\n"), [(1, "useless-rule")]);
        assert_eq!(ignore("a/*.log\n*.txt\n?.log\nfoo*\nfo\n"), []);
    }

    #[test]
    fn a_file_of_an_ignored_folder_cannot_come_back() {
        assert_eq!(ignore("build/\n!build/keep.txt\n"), [(2, "closed-folder")]);
        assert_eq!(ignore("*\n!src/main.rs\n"), [(2, "closed-folder")]);
        assert_eq!(ignore("*\n!src/\n!src/main.rs\n"), []);
        assert_eq!(ignore("build/*\n!build/keep.txt\n"), []);
    }

    #[test]
    fn patterns_that_mean_something_else() {
        assert_eq!(
            ignore("*.log # logs\n./dist\nout\\bin\n"),
            [(1, "trailing-comment"), (2, "relative-pattern"), (3, "backslash")]
        );
        assert_eq!(parse(Kind::Ignore, "./dist").problems()[0].fix.as_ref().unwrap().1, "/dist");
    }

    #[test]
    fn owners() {
        let text = "* @all\n/docs/ @docs a@b.c # note\n\n[Backend] @back\n/api/ @org/api\nsrc/ @\n!x @y\n/x nobody\n";
        assert_eq!(problems(Kind::Owners, text), [(6, "owner"), (7, "owners-negation"), (8, "owner")]);
        let rules = parse(Kind::Owners, text);
        assert_eq!(rules.owners().into_iter().collect::<Vec<_>>(), ["@all", "@docs", "@org/api", "a@b.c"]);
        assert_eq!(
            problems(Kind::Owners, "/docs/ @a\n*.md @b\n* @c\n"),
            [(1, "overridden-owners"), (2, "overridden-owners")]
        );
        // Another section asks its own owners.
        assert_eq!(problems(Kind::Owners, "[A]\n/docs/ @a\n[B]\n* @c\n"), []);
    }

    #[test]
    fn unmatched_rules() {
        let files: Vec<String> = ["docs/a.md", "docs/x/b.md", "src/main.rs"].map(String::from).into();
        let none = |text: &str| -> Vec<String> {
            let rules = parse(Kind::Owners, text);
            rules.unmatched(&files, &|| false).into_iter().map(|r| r.pattern.clone()).collect()
        };
        assert_eq!(
            none("* @a\n/docs/ @a\n/doc/ @a\nx/ @a\n*.py @a\n/src/*.rs @a\n/src/*.md @a\nmain.rs @a\n"),
            ["/doc/", "*.py", "/src/*.md"]
        );
        let direct = parse(Kind::Owners, "docs/* @a");
        assert!(direct.rules[0].takes("docs/a.md") && !direct.rules[0].takes("docs/x/b.md"));
    }

    /// Removing a rule reported as useless changes nothing for Git itself.
    #[test]
    fn useless_rules_are_useless_to_git() {
        let dir = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let mut command = std::process::Command::new("git");
            command.current_dir(dir.path()).args(args).env("GIT_CONFIG_GLOBAL", "/dev/null");
            command
        };
        assert!(git(&["init", "-q"]).status().unwrap().success());
        let names = ["a", "b", "ab", "a.b"];
        let mut paths = Vec::new();
        for x in names {
            for y in names {
                paths.push(format!("{x}/{y}"));
                paths.extend(names.map(|z| format!("{x}/c/{y}/{z}")));
            }
        }
        std::fs::write(dir.path().join("paths"), paths.join("\n")).unwrap();
        let ignored = |rules: &str| {
            std::fs::write(dir.path().join(".gitignore"), rules).unwrap();
            let input = std::fs::File::open(dir.path().join("paths")).unwrap();
            git(&["check-ignore", "--no-index", "--stdin"]).stdin(input).output().unwrap().stdout
        };
        let parts = ["a", "b", "ab", "*", "**", "a*", "*b", "?", "a.b", "*.b", "c"];
        let mut seed = 11u32;
        let mut random = |n: usize| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (seed >> 16) as usize % n
        };
        let mut checked = 0;
        while checked < 150 {
            let mut lines = Vec::new();
            for _ in 0..2 + random(4) {
                let path: Vec<&str> = (0..=random(3)).map(|_| parts[random(parts.len())]).collect();
                let sign = if random(3) == 0 { "!" } else { "" };
                let root = if random(4) == 0 { "/" } else { "" };
                let folder = if random(4) == 0 { "/" } else { "" };
                lines.push(format!("{sign}{root}{}{folder}", path.join("/")));
            }
            let text = lines.join("\n");
            let Some(found) = parse(Kind::Ignore, &text).problems().into_iter().next() else { continue };
            checked += 1;
            let line = text[..found.at.start].matches('\n').count();
            let mut without = lines.clone();
            without.remove(line);
            let same = ignored(&text) == ignored(&without.join("\n"));
            assert!(same, "line {} of\n{text}\n{}", line + 1, found.message);
        }
    }

    /// The same matches as the `ignore` crate's.
    #[test]
    fn patterns_match_like_git() {
        let parts = ["a", "b", "ab", "*", "**", "a*", "*b", "?", "[ab]", "[!a]", "a.b", "*.b", "a**b", "\\\\*", "**b"];
        let names = ["a", "b", "ab", "a.b", "ba", "*", "acb"];
        let mut seed = 5u32;
        let mut random = |n: usize| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (seed >> 16) as usize % n
        };
        for _ in 0..4000 {
            let parts: Vec<&str> = (0..=random(3)).map(|_| parts[random(parts.len())]).collect();
            let ends = [["", ""], ["/", ""], ["", "/"], ["/", "/"]][random(4)];
            let pattern = format!("{}{}{}", ends[0], parts.join("/"), ends[1]);
            let path = (0..=random(4)).map(|_| names[random(names.len())]).collect::<Vec<_>>().join("/");
            let folder = random(2) == 0;
            let mut builder = ignore::gitignore::GitignoreBuilder::new("");
            builder.add_line(None, &pattern).unwrap();
            let theirs = builder.build().unwrap().matched(&path, folder).is_ignore();
            let ours = Pattern::new(&pattern).is_some_and(|p| p.matches(&path, folder));
            assert_eq!(ours, theirs, "{pattern} on {path} (folder: {folder})");
        }
    }

    #[test]
    fn places_to_complete() {
        assert_eq!(path_at(Kind::Ignore, "a\n!/src/ma", 10), Some(("src".into(), 8..10)));
        assert_eq!(path_at(Kind::Ignore, "do", 2), Some((".".into(), 0..2)));
        assert_eq!(path_at(Kind::Ignore, "*/a", 3), None);
        assert_eq!(path_at(Kind::Owners, "/a @b", 5), None);
        assert_eq!(owner_at("/a @b", 5), Some(3..5));
        assert_eq!(owner_at("/a", 2), None);
    }
}
