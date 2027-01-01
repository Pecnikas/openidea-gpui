//! A command line in a string: what it runs, and the scripts of the same file it calls.

use super::{Paints, Role};
use crate::value::Span;

/// A text whose bytes come from another one: a JSON string without its escapes, a word without its quotes.
#[derive(Clone, Debug, Default)]
pub(super) struct Source {
    pub text: String,
    /// Where each byte comes from.
    from: Vec<Span>,
}

impl Source {
    fn push(&mut self, c: char, from: Span) {
        self.text.push(c);
        self.from.extend(std::iter::repeat_n(from, c.len_utf8()));
    }

    /// The contents of a JSON string that starts at `base`.
    pub fn json(raw: &str, base: usize) -> Self {
        let mut out = Self::default();
        let mut chars = raw.char_indices().peekable();
        while let Some((at, c)) = chars.next() {
            let mut value = c;
            if c == '\\' {
                match chars.next() {
                    Some((_, 'n')) => value = '\n',
                    Some((_, 'r' | 't' | 'b' | 'f')) => value = ' ',
                    Some((u, 'u')) => {
                        let code = raw.get(u + 1..u + 5).and_then(|hex| u32::from_str_radix(hex, 16).ok());
                        if let Some(code) = code {
                            value = char::from_u32(code).unwrap_or('\u{fffd}');
                            (0..4).for_each(|_| _ = chars.next());
                        }
                    }
                    Some((_, other)) => value = other,
                    None => {}
                }
            }
            let end = chars.peek().map_or(raw.len(), |(at, _)| *at);
            out.push(value, base + at..base + end);
        }
        out
    }

    /// The same text up to the byte of the other one.
    pub fn before(&self, offset: usize) -> Self {
        let len = self.from.iter().take_while(|from| from.end <= offset).count();
        self.part(0..len)
    }

    /// The same text with a letter more.
    pub fn with_letter(mut self) -> Self {
        let end = self.from.last().map_or(0, |from| from.end);
        self.push('x', end..end);
        self
    }

    fn part(&self, range: Span) -> Self {
        Self { text: self.text[range.clone()].to_owned(), from: self.from[range].to_vec() }
    }

    pub fn span(&self, range: Span) -> Span {
        if range.is_empty() {
            let at = self.from.get(range.start).map_or(0, |from| from.start);
            return at..at;
        }
        self.from[range.start].start..self.from[range.end - 1].end
    }

    fn whole(&self) -> Span {
        self.span(0..self.text.len())
    }

    /// Paints `range` as `role`, and the variables in it as what they are.
    fn paint(&self, range: Span, role: Role, out: &mut Paints) {
        let text = &self.text[..range.end];
        let mut from = range.start;
        let mut at = range.start;
        while let Some(found) = text[at..].find(['$', '%']).map(|n| at + n) {
            let rest = &text[found + 1..];
            let named = rest.find(|c: char| !c.is_alphanumeric() && c != '_').unwrap_or(rest.len());
            let len = match (text.as_bytes()[found], rest.as_bytes().first()) {
                (b'$', Some(b'{')) => rest.find('}').map_or(rest.len(), |end| end + 1),
                (b'$', _) => named,
                _ if named > 0 && rest[named..].starts_with('%') => named + 1,
                _ => 0,
            };
            at = found + 1 + len;
            if len > 0 {
                out.push((self.span(from..found), role));
                out.push((self.span(found..at), Role::Variable));
                from = at;
            }
        }
        out.push((self.span(from..range.end), role));
    }
}

/// How sure it is that a command means a script.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Calls {
    /// `npm run x` runs nothing but a script.
    Script,
    /// `yarn x` runs a script, else a program of a dependency.
    ScriptOrProgram,
    /// `npm start` does something without a script too, and `--if-present` allows for that.
    Maybe,
}

/// A script that a command runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Call {
    /// A name, or a pattern of npm-run-all and concurrently: `build:*`.
    pub name: String,
    pub span: Span,
    pub calls: Calls,
}

impl Call {
    pub fn is_pattern(&self) -> bool {
        self.name.contains('*')
    }

    /// Whether the call runs the script `name`. `*` stops at a `:`, `**` doesn't.
    pub fn runs(&self, name: &str) -> bool {
        fn matches(pattern: &str, name: &str) -> bool {
            let Some(star) = pattern.find('*') else { return pattern == name };
            let Some(rest) = name.strip_prefix(&pattern[..star]) else { return false };
            let any = pattern[star..].starts_with("**");
            let after = &pattern[star + if any { 2 } else { 1 }..];
            let ends = rest.char_indices().map(|(at, _)| at).chain([rest.len()]);
            ends.take_while(|at| any || !rest[..*at].contains(':')).any(|at| matches(after, &rest[at..]))
        }
        matches(&self.name, name)
    }
}

struct Word {
    /// In the command line, with its quotes.
    at: Span,
    /// Without them.
    value: Source,
    quoted: bool,
}

/// Reads `source`: its parts go to `paints` in order, the scripts it runs to `calls`.
pub(super) fn read(source: &Source, paints: &mut Paints, calls: &mut Vec<Call>) {
    let text = &source.text;
    let bytes = text.as_bytes();
    let mut words: Vec<Word> = Vec::new();
    let mut at = 0;
    while let Some(c) = text[at..].chars().next() {
        match c {
            _ if c.is_whitespace() && c != '\n' => at += c.len_utf8(),
            '&' | '|' | ';' | '(' | ')' | '\n' | '<' | '>' => {
                let len = bytes[at..].iter().take(2).take_while(|b| **b == bytes[at]).count();
                let len = if matches!(c, '(' | ')' | '\n') { 1 } else { len };
                // A redirection belongs to its command, and `>&1` to the redirection.
                let end = if matches!(c, '<' | '>') {
                    let end = at + len;
                    end + usize::from(bytes.get(end) == Some(&b'&'))
                } else {
                    at + len
                };
                if matches!(c, '<' | '>') {
                    words.push(Word { at: at..end, value: Source::default(), quoted: false });
                } else {
                    command(source, &std::mem::take(&mut words), paints, calls);
                    paints.push((source.span(at..end), Role::Separator));
                }
                at = end;
            }
            _ => {
                let word = word(source, at);
                at = word.at.end;
                words.push(word);
            }
        }
    }
    command(source, &words, paints, calls);
}

fn word(source: &Source, start: usize) -> Word {
    let text = &source.text;
    let (mut value, mut quoted, mut quote, mut at) = (Source::default(), false, None, start);
    while let Some(c) = text[at..].chars().next() {
        let next = at + c.len_utf8();
        match (quote, c) {
            (None, '"' | '\'') => (quote, quoted) = (Some(c), true),
            (Some(q), _) if q == c => quote = None,
            // Any other backslash is one of a path on Windows.
            (None | Some('"'), '\\') if text[next..].starts_with(['"', '\'', '$', ' ', '\\']) => {
                let escaped = text[next..].chars().next().unwrap_or(c);
                value.push(escaped, source.span(at..next + 1));
                at = next + 1;
                continue;
            }
            (None, _) if c.is_whitespace() || "&|;()<>".contains(c) => break,
            _ => value.push(c, source.span(at..next)),
        }
        at = next;
    }
    Word { at: start..at, value, quoted }
}

/// Whether a word sets a variable for the command after it, and how long its name is.
fn assignment(word: &str) -> Option<usize> {
    let name = word.find('=')?;
    let valid = |c: char| c.is_ascii_alphanumeric() || c == '_';
    (name > 0 && word[..name].chars().all(valid) && !word.starts_with(|c: char| c.is_ascii_digit())).then_some(name)
}

/// What a program is called without its folder and the ending Windows gives it.
fn program_name(word: &str) -> &str {
    let name = word.rsplit(['/', '\\']).next().unwrap_or(word);
    name.strip_suffix(".cmd").or_else(|| name.strip_suffix(".exe")).unwrap_or(name)
}

fn command(source: &Source, words: &[Word], paints: &mut Paints, calls: &mut Vec<Call>) {
    /// Programs that run the command after them.
    const WRAPPERS: &[&str] =
        &["cross-env", "cross-env-shell", "env", "npx", "bunx", "dotenv", "dotenvx", "time", "exec", "sudo", "nice"];
    let mut next = 0;
    // `NODE_ENV=production`, then a program, which may only be there to run the next one.
    while let Some(word) = words.get(next) {
        let text = &source.text[word.at.clone()];
        if let Some(name) = assignment(text) {
            let start = word.at.start;
            paints.push((source.span(start..start + name), Role::Variable));
            paints.push((source.span(start + name..start + name + 1), Role::Separator));
            source.paint(start + name + 1..word.at.end, Role::Text, paints);
            next += 1;
            continue;
        }
        if word.value.text.starts_with('-') {
            flag(source, word, paints);
            next += 1;
            continue;
        }
        if word.value.text.is_empty() {
            break;
        }
        source.paint(word.at.clone(), Role::Program, paints);
        let name = program_name(&word.value.text);
        next += 1;
        if WRAPPERS.contains(&name) {
            continue;
        }
        let found = calls.len();
        script_calls(name, &words[next..], calls);
        let own: Vec<Call> = calls[found..].to_vec();
        arguments(source, name, &words[next..], &own, paints, calls);
        return;
    }
    arguments(source, "", &words[next..], &[], paints, calls);
}

fn flag(source: &Source, word: &Word, paints: &mut Paints) {
    let text = &source.text[word.at.clone()];
    let name = word.at.start + text.find('=').unwrap_or(text.len());
    source.paint(word.at.start..name, Role::Flag, paints);
    if name < word.at.end {
        paints.push((source.span(name..name + 1), Role::Separator));
        source.paint(name + 1..word.at.end, Role::Text, paints);
    }
}

fn arguments(source: &Source, program: &str, words: &[Word], own: &[Call], paints: &mut Paints, calls: &mut Vec<Call>) {
    let concurrent = matches!(program, "concurrently" | "conc");
    for (n, word) in words.iter().enumerate() {
        let value = &word.value.text;
        let after = |flags: &[&str]| n > 0 && flags.contains(&words[n - 1].value.text.as_str());
        let named = own.iter().find(|call| {
            let span = word.value.whole();
            span.start <= call.span.start && call.span.end <= span.end
        });
        let nested = word.quoted && value.contains(' ');
        if value.is_empty() && !word.quoted {
            paints.push((source.span(word.at.clone()), Role::Separator));
        } else if let Some(call) = named {
            paints.push((call.span.clone(), Role::Package));
        } else if nested && (concurrent && !after(NAMES) || after(&["-c", "-x", "--exec"])) {
            read(&word.value, paints, calls);
        } else if value.starts_with('-') && !word.quoted {
            flag(source, word, paints);
        } else {
            source.paint(word.at.clone(), Role::Text, paints);
        }
    }
}

/// The options of concurrently whose value is no command.
const NAMES: &[&str] = &["-n", "--names", "-c", "--prefix-colors", "-p", "--prefix"];

/// The options of package managers that take a value, and those that lead to another package.
const WITH_VALUE: &[&str] = &["--prefix", "-C", "--dir", "--cwd", "-w", "--workspace", "-F", "--filter", "--loglevel"];
const ELSEWHERE: &[&str] = &[
    "--prefix",
    "-C",
    "--dir",
    "--cwd",
    "-w",
    "--workspace",
    "-F",
    "--filter",
    "-r",
    "--recursive",
    "--workspaces",
    "-ws",
    "--workspace-root",
];

const PNPM: &[&str] = &[
    "add",
    "approve-builds",
    "audit",
    "bin",
    "c",
    "cat-file",
    "cat-index",
    "config",
    "create",
    "dedupe",
    "deploy",
    "dlx",
    "env",
    "exec",
    "fetch",
    "find-hash",
    "help",
    "i",
    "import",
    "init",
    "install",
    "install-test",
    "it",
    "licenses",
    "link",
    "list",
    "ll",
    "ln",
    "login",
    "logout",
    "ls",
    "node",
    "outdated",
    "pack",
    "patch",
    "patch-commit",
    "patch-remove",
    "prune",
    "publish",
    "rb",
    "rebuild",
    "recursive",
    "remove",
    "rm",
    "root",
    "self-update",
    "server",
    "setup",
    "store",
    "un",
    "uninstall",
    "unlink",
    "up",
    "update",
    "upgrade",
    "version",
    "view",
    "why",
];
const YARN: &[&str] = &[
    "add",
    "audit",
    "autoclean",
    "bin",
    "cache",
    "check",
    "config",
    "constraints",
    "create",
    "dedupe",
    "dlx",
    "exec",
    "explain",
    "generate-lock-entry",
    "global",
    "help",
    "import",
    "info",
    "init",
    "install",
    "licenses",
    "link",
    "list",
    "login",
    "logout",
    "node",
    "npm",
    "outdated",
    "owner",
    "pack",
    "patch",
    "patch-commit",
    "plugin",
    "policies",
    "publish",
    "rebuild",
    "remove",
    "search",
    "self-update",
    "set",
    "stage",
    "tag",
    "team",
    "unlink",
    "unplug",
    "up",
    "upgrade",
    "upgrade-interactive",
    "version",
    "versions",
    "why",
    "workspace",
    "workspaces",
];
const BUN: &[&str] = &[
    "add", "audit", "build", "create", "exec", "help", "i", "info", "init", "install", "link", "outdated", "patch",
    "pm", "publish", "remove", "repl", "test", "unlink", "update", "upgrade", "why", "x",
];

/// The scripts that `program` runs with these arguments.
fn script_calls(program: &str, words: &[Word], calls: &mut Vec<Call>) {
    let mut add = |value: &Source, range: Span, kind: Calls| {
        let name = value.text[range.clone()].to_owned();
        // `{1}` and `$X` are only known when it runs.
        if !name.is_empty() && !name.contains(['$', '{', '%', '/', '"']) {
            calls.push(Call { name, span: value.span(range), calls: kind });
        }
    };
    match program {
        "npm-run-all" | "npm-run-all2" | "run-s" | "run-p" => {
            let mut skip = false;
            for word in words {
                let value = &word.value.text;
                if std::mem::take(&mut skip) || value.is_empty() {
                    continue;
                }
                if value == "--" {
                    break;
                }
                if value.starts_with('-') {
                    skip = matches!(value.as_str(), "--max-parallel" | "--npm-path");
                    continue;
                }
                // The arguments of a script stand in the same quotes.
                add(&word.value, 0..value.find(' ').unwrap_or(value.len()), Calls::Script);
            }
        }
        "concurrently" | "conc" => {
            for word in words {
                let value = &word.value.text;
                let Some(colon) = value.find(':') else { continue };
                if matches!(&value[..colon], "npm" | "pnpm" | "yarn" | "bun" | "node") {
                    add(&word.value, colon + 1..value.find(' ').unwrap_or(value.len()), Calls::Script);
                }
            }
        }
        "node" => {
            for (n, word) in words.iter().enumerate() {
                match word.value.text.as_str() {
                    "--run" => {
                        if let Some(next) = words.get(n + 1) {
                            add(&next.value, 0..next.value.text.len(), Calls::Script);
                        }
                        break;
                    }
                    value if value.starts_with("--run=") => {
                        add(&word.value, 6..value.len(), Calls::Script);
                        break;
                    }
                    value if !value.starts_with('-') => break,
                    _ => {}
                }
            }
        }
        "npm" | "pnpm" | "yarn" | "bun" => {
            let own = || words.iter().take_while(|w| w.value.text != "--");
            let option = |w: &Word, of: &[&str]| of.contains(&w.value.text.split('=').next().unwrap_or_default());
            if own().any(|w| option(w, ELSEWHERE)) {
                return;
            }
            let optional = own().any(|w| w.value.text == "--if-present");
            let mut skip = false;
            let mut plain = own().filter(|w| {
                let value = &w.value.text;
                let skipped = std::mem::replace(&mut skip, WITH_VALUE.contains(&value.as_str()));
                !skipped && !value.starts_with('-') && !value.is_empty()
            });
            let Some(first) = plain.next() else { return };
            let sure = |kind| if optional { Calls::Maybe } else { kind };
            let of = |list: &[&str]| !list.contains(&first.value.text.as_str());
            match (program, first.value.text.as_str()) {
                (_, "run") | ("npm", "run-script" | "rum" | "urn") | ("pnpm", "run-script") => {
                    let Some(name) = plain.next() else { return };
                    // npm answers `npm run env` itself. Yarn and Bun look for programs too.
                    let kind = match program {
                        "npm" if name.value.text == "env" => Calls::Maybe,
                        "npm" | "pnpm" => Calls::Script,
                        _ => Calls::ScriptOrProgram,
                    };
                    add(&name.value, 0..name.value.text.len(), sure(kind));
                }
                ("npm" | "pnpm", "t" | "tst") => {}
                ("npm" | "pnpm" | "yarn", "test") => add(&first.value, 0..4, sure(Calls::Script)),
                (_, "start" | "stop" | "restart") => add(&first.value, 0..first.value.text.len(), Calls::Maybe),
                ("pnpm", _) if of(PNPM) => add(&first.value, 0..first.value.text.len(), sure(Calls::ScriptOrProgram)),
                ("yarn", _) if of(YARN) => add(&first.value, 0..first.value.text.len(), sure(Calls::ScriptOrProgram)),
                ("bun", name) if of(BUN) && !name.contains('.') => {
                    add(&first.value, 0..name.len(), sure(Calls::ScriptOrProgram));
                }
                _ => {}
            }
        }
        _ => {}
    }
}
