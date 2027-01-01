//! Files of `name = value` lines: `.env`, `.properties` and the INI dialects whose readers reject mistakes.

use crate::names::Names;
use crate::value::Span;
use crate::{Format, Item, ItemKind, Problem};
use std::collections::HashMap;
use std::path::Path;

/// A key some tool reads: section (or ""), name, what it does, accepted values.
type Known = (&'static str, &'static str, &'static str, &'static [&'static str]);

const FLAG: &[&str] = &["true", "false"];

const GRADLE: &[Known] = &[
    ("", "org.gradle.jvmargs", "JVM arguments of the Gradle daemon.", &["-Xmx2g -XX:MaxMetaspaceSize=512m"]),
    ("", "org.gradle.parallel", "Builds decoupled projects in parallel.", FLAG),
    ("", "org.gradle.caching", "Reuses task outputs from the build cache.", FLAG),
    ("", "org.gradle.caching.debug", "Logs the build cache key of each task.", FLAG),
    ("", "org.gradle.configuration-cache", "Caches the result of the configuration phase.", FLAG),
    (
        "",
        "org.gradle.configuration-cache.problems",
        "What a configuration cache problem does to the build.",
        &["fail", "warn"],
    ),
    ("", "org.gradle.configuration-cache.parallel", "Stores and loads the configuration cache in parallel.", FLAG),
    ("", "org.gradle.configureondemand", "Configures only the projects the requested tasks need.", FLAG),
    ("", "org.gradle.console", "The console output.", &["auto", "plain", "colored", "rich", "verbose"]),
    ("", "org.gradle.continue", "Goes on after a task fails.", FLAG),
    ("", "org.gradle.daemon", "Runs builds in the daemon.", FLAG),
    ("", "org.gradle.daemon.idletimeout", "Milliseconds an idle daemon stays; three hours by default.", &[]),
    ("", "org.gradle.debug", "Waits for a debugger on port 5005.", FLAG),
    ("", "org.gradle.java.home", "The JDK of the Gradle daemon.", &[]),
    ("", "org.gradle.java.installations.auto-detect", "Finds the JDKs installed on the machine.", FLAG),
    ("", "org.gradle.java.installations.auto-download", "Downloads the JDK a toolchain asks for.", FLAG),
    ("", "org.gradle.java.installations.paths", "More folders with JDKs, separated by commas.", &[]),
    ("", "org.gradle.logging.level", "The log level.", &["quiet", "warn", "lifecycle", "info", "debug"]),
    ("", "org.gradle.logging.stacktrace", "When stack traces are printed.", &["internal", "all", "full"]),
    ("", "org.gradle.priority", "The scheduling priority of the daemon.", &["low", "normal"]),
    ("", "org.gradle.vfs.watch", "Watches the file system between builds.", FLAG),
    ("", "org.gradle.warning.mode", "How deprecation warnings are shown.", &["all", "fail", "summary", "none"]),
    ("", "org.gradle.workers.max", "How many workers Gradle may use.", &[]),
    ("", "kotlin.code.style", "The Kotlin code style of the project.", &["official", "obsolete"]),
    ("", "kotlin.daemon.jvmargs", "JVM arguments of the Kotlin daemon.", &[]),
    ("", "kotlin.incremental", "Compiles Kotlin incrementally.", FLAG),
    ("", "android.useAndroidX", "Uses AndroidX instead of the support libraries.", FLAG),
    ("", "android.nonTransitiveRClass", "Keeps the resources of dependencies out of a module's `R` class.", FLAG),
    ("", "android.enableJetifier", "Rewrites dependencies from the support libraries to AndroidX.", FLAG),
];

const NPMRC: &[Known] = &[
    ("", "registry", "The base URL of the package registry.", &["https://registry.npmjs.org/"]),
    ("", "access", "The access of scoped packages when published.", &["public", "restricted"]),
    ("", "audit", "Submits audit reports on install.", FLAG),
    ("", "auto-install-peers", "pnpm: installs missing peer dependencies.", FLAG),
    ("", "cache", "The folder of npm's cache.", &[]),
    ("", "engine-strict", "Refuses packages that do not support this Node.js version.", FLAG),
    ("", "fund", "Shows how many packages look for funding.", FLAG),
    ("", "ignore-scripts", "Does not run the scripts of packages.", FLAG),
    ("", "legacy-peer-deps", "Ignores peer dependencies while building the tree.", FLAG),
    ("", "loglevel", "What is logged.", &["silent", "error", "warn", "notice", "http", "info", "verbose", "silly"]),
    ("", "node-linker", "pnpm: how packages are linked into node_modules.", &["isolated", "hoisted", "pnp"]),
    ("", "package-lock", "Reads and writes package-lock.json.", FLAG),
    ("", "prefer-offline", "Uses cached packages without looking for newer data.", FLAG),
    ("", "progress", "Shows a progress bar.", FLAG),
    ("", "proxy", "The proxy for HTTP requests.", &[]),
    ("", "https-proxy", "The proxy for HTTPS requests.", &[]),
    ("", "save-exact", "Saves dependencies with an exact version.", FLAG),
    ("", "save-prefix", "The prefix of saved versions.", &["^", "~"]),
    ("", "shamefully-hoist", "pnpm: puts every package at the top of node_modules.", FLAG),
    ("", "strict-peer-dependencies", "pnpm: fails on missing or wrong peer dependencies.", FLAG),
    ("", "strict-ssl", "Checks certificates of HTTPS requests.", FLAG),
];

const GIT: &[Known] = &[
    ("alias", "", "Your own commands: `co = checkout`.", &[]),
    (
        "branch",
        "autoSetupMerge",
        "Whether new branches track the one they start from.",
        &["true", "false", "always", "inherit", "simple"],
    ),
    ("branch", "autoSetupRebase", "Whether pull rebases in new branches.", &["never", "local", "remote", "always"]),
    ("branch", "sort", "The order of `git branch`.", &["-committerdate", "refname"]),
    ("color", "ui", "When output is coloured.", &["auto", "always", "never"]),
    ("commit", "gpgSign", "Signs every commit.", FLAG),
    ("commit", "template", "A file with the first text of a commit message.", &[]),
    ("commit", "verbose", "Shows the diff while a message is written.", FLAG),
    ("core", "autocrlf", "Converts line breaks on checkout and commit.", &["true", "false", "input"]),
    ("core", "editor", "The editor for messages.", &[]),
    ("core", "eol", "The line breaks of the working tree.", &["lf", "crlf", "native"]),
    ("core", "excludesFile", "A file with patterns to ignore everywhere.", &[]),
    ("core", "fileMode", "Whether the executable bit counts as a change.", FLAG),
    ("core", "fsmonitor", "Watches the working tree to make status faster.", FLAG),
    ("core", "hooksPath", "The folder of the hooks.", &[]),
    ("core", "ignoreCase", "Whether the file system ignores case.", FLAG),
    ("core", "pager", "The program that shows long output.", &[]),
    ("core", "sshCommand", "The command used instead of ssh.", &[]),
    ("credential", "helper", "The program that keeps credentials.", &["store", "cache", "osxkeychain", "manager"]),
    ("diff", "algorithm", "The diff algorithm.", &["default", "minimal", "patience", "histogram"]),
    ("diff", "colorMoved", "Colours moved lines.", &["no", "default", "plain", "blocks", "zebra", "dimmed-zebra"]),
    ("diff", "tool", "The tool of `git difftool`.", &[]),
    ("fetch", "prune", "Removes remote branches that are gone.", FLAG),
    ("fetch", "parallel", "How many fetches run at once.", &[]),
    ("gpg", "format", "The format of signatures.", &["openpgp", "ssh", "x509"]),
    ("help", "autoCorrect", "What happens to a mistyped command.", &["prompt", "never", "immediate"]),
    ("include", "path", "Another configuration file to read.", &[]),
    ("init", "defaultBranch", "The first branch of a new repository.", &["main"]),
    ("merge", "conflictStyle", "How conflicts are written.", &["merge", "diff3", "zdiff3"]),
    ("merge", "ff", "Whether merges fast-forward.", &["true", "false", "only"]),
    ("merge", "tool", "The tool of `git mergetool`.", &[]),
    ("pull", "ff", "Whether pull fast-forwards.", &["true", "false", "only"]),
    ("pull", "rebase", "Rebases instead of merging on pull.", &["true", "false", "merges", "interactive"]),
    ("push", "autoSetupRemote", "Sets the upstream on the first push.", FLAG),
    ("push", "default", "What `git push` pushes.", &["simple", "current", "upstream", "matching", "nothing"]),
    ("push", "followTags", "Pushes annotated tags with their commits.", FLAG),
    ("rebase", "autoSquash", "Moves fixup! and squash! commits into place.", FLAG),
    ("rebase", "autoStash", "Stashes changes before a rebase.", FLAG),
    ("rebase", "updateRefs", "Moves the branches that point into the rebased commits.", FLAG),
    ("remote", "fetch", "What is fetched from the remote.", &[]),
    ("remote", "pushurl", "The URL pushed to.", &[]),
    ("remote", "url", "The URL of the remote.", &[]),
    ("rerere", "enabled", "Remembers how conflicts were resolved.", FLAG),
    ("submodule", "path", "Where the submodule is in the project.", &[]),
    ("submodule", "url", "The URL of the submodule.", &[]),
    ("submodule", "branch", "The branch `git submodule update --remote` follows.", &[]),
    ("submodule", "shallow", "Clones the submodule without its history.", FLAG),
    ("tag", "gpgSign", "Signs every tag.", FLAG),
    ("user", "email", "The email of your commits.", &[]),
    ("user", "name", "The name of your commits.", &[]),
    ("user", "signingKey", "The key commits are signed with.", &[]),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Dialect {
    Env,
    Properties,
    Git,
    /// Read by Python's configparser, which stops at a repeated name or a line it does not understand.
    Python,
    Npm,
    /// Another INI file: only what no reader accepts is a mistake.
    Loose,
    /// HOCON, nginx and whatever else is called `.conf`.
    Unknown,
}

fn dialect(format: Format, path: &Path) -> Dialect {
    let name = path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default();
    match (format, &*name) {
        (Format::Dotenv, _) => Dialect::Env,
        (Format::Properties, _) => Dialect::Properties,
        (_, ".gitconfig" | ".gitmodules") => Dialect::Git,
        (
            _,
            "setup.cfg" | "tox.ini" | "pytest.ini" | "mypy.ini" | ".coveragerc" | ".flake8" | ".pypirc" | ".pylintrc"
            | "pylintrc",
        ) => Dialect::Python,
        (_, ".npmrc") => Dialect::Npm,
        // The editor checks it with its own inspections.
        (_, ".editorconfig") => Dialect::Unknown,
        (_, name) if name.ends_with(".ini") => Dialect::Loose,
        _ => Dialect::Unknown,
    }
}

fn known(dialect: Dialect, path: &Path) -> &'static [Known] {
    match dialect {
        Dialect::Properties if path.file_name().is_some_and(|n| n == "gradle.properties") => GRADLE,
        Dialect::Npm => NPMRC,
        Dialect::Git => GIT,
        _ => &[],
    }
}

struct Line {
    /// Its section, lower case, without the quoted part.
    section: String,
    whole: Span,
    kind: Kind,
}

enum Kind {
    /// The name in brackets as written; `None` without its closing bracket.
    Section(Option<String>),
    Pair {
        key: Span,
        value: Span,
    },
    /// Neither: a word alone.
    Word(Span),
}

fn trimmed(text: &str, span: Span) -> Span {
    let part = &text[span.clone()];
    let start = span.start + part.len() - part.trim_start().len();
    start..start + part.trim().len()
}

fn lines(text: &str, dialect: Dialect) -> Vec<Line> {
    let mut out: Vec<Line> = Vec::new();
    let mut section = String::new();
    let mut at = 0;
    let mut continued = false;
    while at < text.len() {
        let start = at;
        let mut end = text[at..].find('\n').map_or(text.len(), |i| at + i);
        at = end + 1;
        let line = text[start..end].trim_end_matches('\r');
        let backslash = line.len() - line.trim_end_matches('\\').len();
        let goes_on = backslash % 2 == 1 && matches!(dialect, Dialect::Properties | Dialect::Git);
        if std::mem::replace(&mut continued, goes_on) {
            continue;
        }
        let comment = match dialect {
            Dialect::Env => line.trim_start().starts_with('#'),
            Dialect::Properties => line.trim_start().starts_with(['#', '!']),
            _ => line.trim_start().starts_with(['#', ';']),
        };
        let content = trimmed(text, start..start + line.len());
        if comment || content.is_empty() {
            continue;
        }
        let sections = !matches!(dialect, Dialect::Env | Dialect::Properties);
        // The further lines of a value.
        if sections
            && dialect != Dialect::Git
            && line.starts_with([' ', '\t'])
            && out.iter().any(|l| matches!(l.kind, Kind::Pair { .. }))
        {
            continue;
        }
        if sections && text[content.clone()].starts_with('[') {
            let name = text[content.clone()][1..].split_once(']').map(|(name, _)| name.trim().to_owned());
            section = name.as_deref().unwrap_or_default().split(['"', ' ']).next().unwrap_or_default().to_lowercase();
            out.push(Line { section: section.clone(), whole: content, kind: Kind::Section(name) });
            continue;
        }
        let body = &text[content.clone()];
        let separator = match dialect {
            Dialect::Env | Dialect::Git | Dialect::Npm => body.find('='),
            Dialect::Properties => {
                let mut before = ' ';
                let found = body.char_indices().find(|(_, c)| {
                    let hit = before != '\\' && matches!(c, '=' | ':' | ' ' | '\t' | '\u{c}');
                    before = *c;
                    hit
                });
                // `key = value`: the blank before the sign is no separator.
                found.map(|(i, _)| {
                    let rest = &body[i..];
                    let sign = rest.trim_start();
                    if sign.starts_with(['=', ':']) { i + rest.len() - sign.len() } else { i }
                })
            }
            _ => body.find(['=', ':']),
        };
        let kind = match separator {
            Some(i) => {
                let mut value = trimmed(text, content.start + i + 1..content.end);
                // Quoted values of `.env` files may span lines.
                if dialect == Dialect::Env
                    && let Some(quote) = text[value.clone()].chars().next().filter(|c| matches!(c, '"' | '\'' | '`'))
                    && !closes(&text[value.start + 1..value.end], quote)
                    && let Some(i) = closing(&text[value.start + 1..], quote)
                {
                    value.end = value.start + 2 + i;
                    end = text[value.end..].find('\n').map_or(text.len(), |i| value.end + i);
                    at = end + 1;
                }
                Kind::Pair { key: trimmed(text, content.start..content.start + i), value }
            }
            None => Kind::Word(content.clone()),
        };
        let whole = content.start..end.max(content.end).min(text.len());
        out.push(Line { section: section.clone(), whole, kind });
    }
    out
}

fn closing(text: &str, quote: char) -> Option<usize> {
    let mut before = ' ';
    text.char_indices()
        .find(|(_, c)| {
            let hit = *c == quote && before != '\\';
            before = if before == '\\' { ' ' } else { *c };
            hit
        })
        .map(|(i, _)| i)
}

fn closes(text: &str, quote: char) -> bool {
    closing(text, quote).is_some()
}

pub fn check(format: Format, path: &Path, text: &str) -> Vec<Problem> {
    let dialect = dialect(format, path);
    let mut out = Vec::new();
    if dialect == Dialect::Unknown {
        return out;
    }
    let mut sections: HashMap<String, ()> = HashMap::new();
    let mut keys: HashMap<(String, String), ()> = HashMap::new();
    let mut current = String::new();
    let mut in_section = false;
    for line in lines(text, dialect) {
        match line.kind {
            Kind::Section(None) => {
                out.push(Problem::error(line.whole, "Unclosed section name: `]` expected.", "section"))
            }
            Kind::Section(Some(name)) => {
                in_section = true;
                if name.is_empty() {
                    out.push(Problem::error(line.whole, "Empty section name.", "section"));
                    continue;
                }
                if dialect == Dialect::Python && sections.insert(name.clone(), ()).is_some() {
                    out.push(Problem::error(line.whole, format!("Duplicate section [{name}]."), "duplicate-section"));
                }
                current = name;
            }
            Kind::Pair { key, value } => {
                let name = text[key.clone()].to_owned();
                let shown = text[value.clone()].to_owned();
                if name.is_empty() {
                    out.push(Problem::error(line.whole, "Name expected before the value.", "name"));
                    continue;
                }
                if dialect == Dialect::Python && !in_section || dialect == Dialect::Git && !in_section {
                    out.push(Problem::error(key.clone(), "This line belongs to no section.", "no-section"));
                    in_section = true;
                }
                if dialect == Dialect::Env {
                    let bare = name.strip_prefix("export ").map_or(name.as_str(), str::trim);
                    if !bare.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-')) {
                        out.push(Problem::error(key.clone(), "A name has letters, digits and `_`.", "name"));
                    } else if bare.starts_with(|c: char| c.is_ascii_digit()) {
                        out.push(Problem::warning(
                            key.clone(),
                            "A name that starts with a digit is no variable in a shell.",
                            "name",
                        ));
                    }
                    let quote = shown.chars().next().filter(|c| matches!(c, '"' | '\''));
                    if let Some(quote) = quote
                        && !closes(&shown[1..], quote)
                    {
                        out.push(Problem::error(value.clone(), "Unclosed quote.", "unclosed-quote"));
                    }
                }
                if dialect == Dialect::Properties {
                    for (i, _) in text[line.whole.clone()].match_indices("\\u") {
                        let at = line.whole.start + i;
                        let slashes = text[..at].len() - text[..at].trim_end_matches('\\').len();
                        let digits = text.get(at + 2..at + 6).is_some_and(|h| h.bytes().all(|b| b.is_ascii_hexdigit()));
                        if slashes.is_multiple_of(2) && !digits {
                            out.push(Problem::error(at..at + 2, "`\\u` takes four hexadecimal digits.", "unicode"));
                        }
                    }
                }
                let repeats = matches!(dialect, Dialect::Env | Dialect::Properties | Dialect::Python);
                let scope = if repeats { current.clone() } else { String::new() };
                let same = if dialect == Dialect::Python { name.to_lowercase() } else { name.clone() };
                if repeats && keys.insert((scope, same), ()).is_some() {
                    let message = format!("Duplicate key \"{name}\".");
                    out.push(match dialect {
                        Dialect::Python => Problem::error(key, message, "duplicate-key"),
                        _ => Problem::warning(key, message, "duplicate-key"),
                    });
                }
            }
            Kind::Word(span) => match dialect {
                Dialect::Env if !text[span.clone()].starts_with("export ") => {
                    out.push(Problem::error(span, "Expected `NAME=value`.", "value"));
                }
                Dialect::Python => out.push(Problem::error(span, "Expected `name = value`.", "value")),
                _ => {}
            },
        }
    }
    out
}

/// The variables of a `.env` file: declared on their line, used as `$NAME` and `${NAME}`.
pub fn names(format: Format, path: &Path, text: &str) -> Vec<Names> {
    let dialect = dialect(format, path);
    if dialect != Dialect::Env {
        return Vec::new();
    }
    let mut out: Vec<Names> = Vec::new();
    for line in lines(text, dialect) {
        let Kind::Pair { key, .. } = line.kind else { continue };
        let written = &text[key.clone()];
        let bare = written.strip_prefix("export ").map_or(written, str::trim);
        let span = key.end - bare.len()..key.end;
        match out.iter_mut().find(|n| n.name == bare) {
            Some(names) => names.declared.push(span),
            None => out.push(Names { name: bare.to_owned(), kind: "variable", declared: vec![span], used: Vec::new() }),
        }
    }
    for (i, _) in text.match_indices('$') {
        let start = i + 1 + usize::from(text[i + 1..].starts_with('{'));
        let len = text[start..].find(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).unwrap_or(text.len() - start);
        if let Some(names) = out.iter_mut().find(|n| n.name == text[start..start + len]) {
            names.used.push(start..start + len);
        }
    }
    out
}

/// `siblings`: other files of the same kind, whose names are offered too (`.env.example`).
pub fn complete(format: Format, path: &Path, text: &str, offset: usize, siblings: &[String]) -> Vec<Item> {
    let dialect = dialect(format, path);
    let start = text[..offset].rfind('\n').map_or(0, |i| i + 1);
    let end = text[offset..].find('\n').map_or(text.len(), |i| offset + i);
    let before = &text[start..offset];
    if before.trim_start().starts_with(['#', ';']) {
        return Vec::new();
    }
    let item = |label: &str, kind, about: &str, insert: String, replace: Span| Item {
        label: label.into(),
        kind,
        detail: None,
        documentation: Some(about.to_owned()).filter(|a| !a.is_empty()),
        insert,
        replace,
        deprecated: false,
        required: false,
    };
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    if dialect == Dialect::Env
        && let Some(dollar) = before.rfind('$')
    {
        let brace = before[dollar + 1..].starts_with('{');
        let from = start + dollar + 1 + usize::from(brace);
        if text[from..offset].chars().all(word) {
            let to = offset + text[offset..end].find(|c| !word(c)).unwrap_or(end - offset);
            let close = if brace && !text[to..].starts_with(['}', ':']) { "\\}" } else { "" };
            let all = names(format, path, text).into_iter().filter(|n| n.declared[0].start < start);
            return all
                .map(|n| item(&n.name, ItemKind::Variable, "", format!("{}{close}", n.name), from..to))
                .collect();
        }
    }
    let known = known(dialect, path);
    let section = lines(&text[..start], dialect).last().map(|l| l.section.clone()).unwrap_or_default();
    if let Some(sign) = before.find('=') {
        let key = before[..sign].trim();
        let from = start + sign + 1;
        let from = from + text[from..offset].len() - text[from..offset].trim_start().len();
        let of = known.iter().find(|(s, name, ..)| *s == section && name.eq_ignore_ascii_case(key));
        let values = of.into_iter().flat_map(|(_, _, about, values)| values.iter().map(|v| (*v, *about)));
        return values
            .map(|(v, about)| item(v, ItemKind::Value, about, crate::complete::escape(v), from..end))
            .collect();
    }
    let from = start + before.len() - before.trim_start().len();
    let valued = text[offset..end].contains('=');
    let to = if valued { offset + text[offset..end].find(['=', ' ']).unwrap_or(0) } else { end };
    let sign = match (valued, dialect) {
        (true, _) => "",
        (_, Dialect::Git) => " = $1",
        _ => "=$1",
    };
    if dialect == Dialect::Env {
        let has: Vec<String> = names(format, path, text).into_iter().map(|n| n.name).collect();
        let mut out: Vec<Item> = Vec::new();
        for sibling in siblings {
            for n in names(format, path, sibling) {
                if !has.contains(&n.name) && !out.iter().any(|i| i.label == n.name) {
                    out.push(item(&n.name, ItemKind::Property, "", format!("{}{sign}", n.name), from..to));
                }
            }
        }
        return out;
    }
    if text[from..offset].starts_with('[') {
        let mut names: Vec<&str> = known.iter().map(|k| k.0).filter(|s| !s.is_empty()).collect();
        names.dedup();
        let close = if text[offset..end].contains(']') { "" } else { "]" };
        let to = offset + text[offset..end].find(']').unwrap_or(end - offset);
        return names
            .into_iter()
            .map(|s| {
                let named = matches!(s, "remote" | "branch" | "submodule") && !close.is_empty();
                let insert = if named { format!("{s} \"$1\"{close}") } else { format!("{s}{close}") };
                item(s, ItemKind::Keyword, "", insert, from + 1..to)
            })
            .collect();
    }
    let fits = known.iter().filter(|(s, name, ..)| *s == section && !name.is_empty());
    fits.map(|(_, name, about, _)| item(name, ItemKind::Property, about, format!("{name}{sign}"), from..to)).collect()
}

pub fn hover(format: Format, path: &Path, text: &str, offset: usize) -> Option<(Span, String)> {
    let dialect = dialect(format, path);
    let line = lines(text, dialect).into_iter().find(|l| l.whole.start <= offset && offset <= l.whole.end)?;
    let Kind::Pair { key, .. } = line.kind else { return None };
    if !(key.start <= offset && offset <= key.end) {
        return None;
    }
    let (_, name, about, values) = known(dialect, path)
        .iter()
        .find(|(s, name, ..)| *s == line.section && name.eq_ignore_ascii_case(&text[key.clone()]))?;
    let values = if values.is_empty() { String::new() } else { format!("\n\nValues: `{}`", values.join("`, `")) };
    Some((key, format!("**{name}**\n\n{about}{values}")))
}
