//! Dockerfiles: instructions across continued lines and heredocs, what each accepts, build stages and variables.

use crate::names::Names;
use crate::value::Span;
use crate::{Item, ItemKind, Problem, Severity};

struct Known {
    name: &'static str,
    usage: &'static str,
    about: &'static str,
    flags: &'static [&'static str],
}

const fn known(name: &'static str, usage: &'static str, about: &'static str, flags: &'static [&'static str]) -> Known {
    Known { name, usage, about, flags }
}

const INSTRUCTIONS: [Known; 18] = [
    known(
        "ADD",
        "ADD ${1:source} ${2:dest}",
        "Copies files, directories, remote files or Git repositories into the image. Local tar archives are unpacked.",
        &["--keep-git-dir", "--checksum", "--chown", "--chmod", "--link", "--exclude", "--unpack"],
    ),
    known("ARG", "ARG ${1:name}", "Defines a variable that `docker build --build-arg name=value` can set.", &[]),
    known("CMD", "CMD [\"${1:executable}\"]", "The default command of a container. Only the last one counts.", &[]),
    known(
        "COPY",
        "COPY ${1:source} ${2:dest}",
        "Copies files and directories from the build context, a stage or an image.",
        &["--from", "--chown", "--chmod", "--link", "--parents", "--exclude"],
    ),
    known(
        "ENTRYPOINT",
        "ENTRYPOINT [\"${1:executable}\"]",
        "The program a container runs. Only the last one counts.",
        &[],
    ),
    known(
        "ENV",
        "ENV ${1:name}=${2:value}",
        "Sets an environment variable for the following instructions and for containers.",
        &[],
    ),
    known(
        "EXPOSE",
        "EXPOSE ${1:port}",
        "Documents the ports the container listens on: `80`, `80/udp`, `8000-8010`.",
        &[],
    ),
    known(
        "FROM",
        "FROM ${1:image}",
        "Starts a build stage from a base image: `FROM image[:tag] [AS name]`.",
        &["--platform"],
    ),
    known(
        "HEALTHCHECK",
        "HEALTHCHECK CMD ${1:command}",
        "How to test that a container still works: `HEALTHCHECK [options] CMD command` or `HEALTHCHECK NONE`.",
        &["--interval", "--timeout", "--start-period", "--start-interval", "--retries"],
    ),
    known("LABEL", "LABEL ${1:key}=\"${2:value}\"", "Adds metadata to the image.", &[]),
    known("MAINTAINER", "MAINTAINER ${1:name}", "Deprecated: use `LABEL org.opencontainers.image.authors=\"…\"`.", &[]),
    known(
        "ONBUILD",
        "ONBUILD ${1:INSTRUCTION}",
        "An instruction to run when the image is the base of another build.",
        &[],
    ),
    known(
        "RUN",
        "RUN ${1:command}",
        "Runs a command and commits its result as a new layer.",
        &["--mount", "--network", "--security", "--device"],
    ),
    known("SHELL", "SHELL [\"${1:executable}\", \"${2:parameters}\"]", "The shell for commands in shell form.", &[]),
    known("STOPSIGNAL", "STOPSIGNAL ${1:signal}", "The signal that stops the container: `SIGTERM`, `9`.", &[]),
    known("USER", "USER ${1:user}", "The user (and group) for the following instructions and for containers.", &[]),
    known("VOLUME", "VOLUME ${1:path}", "Marks paths as mounted from outside the container.", &[]),
    known(
        "WORKDIR",
        "WORKDIR ${1:/path}",
        "The working directory of the following instructions; created when missing.",
        &[],
    ),
];

#[derive(Clone, Debug)]
struct Word {
    span: Span,
    text: String,
}

#[derive(Clone, Debug)]
struct Instruction {
    /// Upper case.
    name: String,
    name_span: Span,
    words: Vec<Word>,
}

impl Instruction {
    /// The words without the leading `--flags`.
    fn args(&self) -> &[Word] {
        let flags = self.words.iter().take_while(|w| w.text.starts_with("--")).count();
        &self.words[flags..]
    }

    fn flags(&self) -> &[Word] {
        &self.words[..self.words.len() - self.args().len()]
    }

    fn span(&self) -> Span {
        self.name_span.start..self.words.last().map_or(self.name_span.end, |w| w.span.end)
    }
}

/// The end of the line at `at`, without its break.
fn line_end(text: &str, at: usize) -> usize {
    text[at..].find('\n').map_or(text.len(), |i| at + i)
}

fn blank(line: &str) -> bool {
    line.trim().is_empty()
}

fn escape_character(text: &str) -> char {
    for line in text.lines() {
        let Some(directive) = line.trim_start().strip_prefix('#') else { break };
        let Some((name, value)) = directive.split_once('=') else { break };
        if name.trim().eq_ignore_ascii_case("escape") {
            return if value.trim() == "`" { '`' } else { '\\' };
        }
    }
    '\\'
}

/// The words of `text[from..to]`; quotes keep blanks together, a continued line goes on.
fn words(text: &str, from: usize, to: usize, escape: char) -> Vec<Word> {
    let mut out: Vec<Word> = Vec::new();
    let mut open: Option<Word> = None;
    let mut quote: Option<char> = None;
    let mut at = from;
    while at < to {
        let rest = &text[at..to];
        let c = rest.chars().next().unwrap_or(' ');
        if c == escape {
            let after = &rest[c.len_utf8()..];
            let line = after.find('\n').unwrap_or(after.len());
            if blank(&after[..line]) {
                at += c.len_utf8() + line + 1;
                // Comments and empty lines do not end a continued instruction.
                while at < to {
                    let end = line_end(text, at).min(to);
                    if !(blank(&text[at..end]) || text[at..end].trim_start().starts_with('#')) {
                        break;
                    }
                    at = end + 1;
                }
                continue;
            }
        }
        if c.is_whitespace() && quote.is_none() {
            out.extend(open.take());
            at += c.len_utf8();
            continue;
        }
        let word = open.get_or_insert_with(|| Word { span: at..at, text: String::new() });
        match quote {
            Some(q) if q == c => quote = None,
            None if matches!(c, '"' | '\'') => quote = Some(c),
            _ => {}
        }
        let mut len = c.len_utf8();
        if c == escape && escape == '\\' {
            len += rest[len..].chars().next().map_or(0, char::len_utf8);
        }
        word.text.push_str(&rest[..len]);
        at += len;
        word.span.end = at;
    }
    out.extend(open);
    out
}

fn parse(text: &str) -> Vec<Instruction> {
    let escape = escape_character(text);
    let mut out = Vec::new();
    let mut at = 0;
    while at < text.len() {
        let end = line_end(text, at);
        let line = &text[at..end];
        if blank(line) || line.trim_start().starts_with('#') {
            at = end + 1;
            continue;
        }
        let start = at + line.len() - line.trim_start().len();
        // The instruction ends with the first line that is not continued.
        let mut stop = end;
        loop {
            let from = text[..stop].rfind('\n').map_or(0, |i| i + 1).max(start);
            let last = &text[from..stop];
            let skipped = from > start && (blank(last) || last.trim_start().starts_with('#'));
            let continued = last.trim_end().ends_with(escape) || skipped;
            if !continued || stop >= text.len() {
                break;
            }
            stop = line_end(text, stop + 1);
        }
        let name_end = start + text[start..stop].find(char::is_whitespace).unwrap_or(stop - start);
        let words = words(text, name_end, stop, escape);
        let name = text[start..name_end].to_ascii_uppercase();
        at = stop + 1;
        // The lines of heredocs belong to it.
        if matches!(name.as_str(), "RUN" | "COPY" | "ADD") {
            for word in &words {
                let Some(tag) =
                    word.text.strip_prefix("<<").map(|t| t.trim_start_matches('-').trim_matches(['"', '\'']))
                else {
                    continue;
                };
                if tag.is_empty() || !tag.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') {
                    continue;
                }
                while at < text.len() {
                    let end = line_end(text, at);
                    let done = text[at..end].trim() == tag;
                    at = end + 1;
                    if done {
                        break;
                    }
                }
            }
        }
        out.push(Instruction { name_span: start..name_end, name, words });
    }
    out
}

fn is_port(text: &str) -> bool {
    let (range, protocol) = text.split_once('/').unwrap_or((text, "tcp"));
    let number = |t: &str| t.parse::<u16>().is_ok();
    let numbers = match range.split_once('-') {
        Some((from, to)) => number(from) && number(to),
        None => number(range),
    };
    text.contains('$') || numbers && ["tcp", "udp", "sctp"].iter().any(|p| protocol.eq_ignore_ascii_case(p))
}

/// `1m30s`, `500ms`, `1.5h`.
fn is_duration(text: &str) -> bool {
    let mut rest = text;
    while !rest.is_empty() {
        let digits = rest.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(rest.len());
        let unit = rest[digits..].find(|c: char| c.is_ascii_digit()).map_or(rest.len(), |i| digits + i);
        if digits == 0 || !matches!(&rest[digits..unit], "ns" | "us" | "µs" | "ms" | "s" | "m" | "h") {
            return false;
        }
        rest = &rest[unit..];
    }
    !text.is_empty()
}

/// Where a quote opens that never closes.
fn open_quote(word: &str) -> Option<usize> {
    let mut open = None;
    let mut before = ' ';
    for (i, c) in word.char_indices() {
        match open {
            Some((_, q)) if q == c && (before != '\\' || q == '\'') => open = None,
            None if matches!(c, '"' | '\'') && before != '\\' => open = Some((i, c)),
            _ => {}
        }
        before = if before == '\\' { ' ' } else { c };
    }
    open.map(|(i, _)| i)
}

pub fn check(text: &str) -> Vec<Problem> {
    let mut out = Vec::new();
    let instructions = parse(text);
    let mut started = false;
    let mut stages: Vec<String> = Vec::new();
    // The last CMD, ENTRYPOINT and HEALTHCHECK of the stage.
    let mut last: Vec<(&str, Span)> = Vec::new();
    for instruction in &instructions {
        let (name, at) = (instruction.name.as_str(), instruction.name_span.clone());
        let Some(known) = INSTRUCTIONS.iter().find(|k| k.name == name) else {
            out.push(Problem::error(at, format!("Unknown instruction: {name}."), "unknown-instruction"));
            started = true;
            continue;
        };
        if !started && !matches!(name, "FROM" | "ARG") {
            out.push(Problem::error(
                at.clone(),
                "The first instruction must be FROM; only ARG may come before it.",
                "no-from",
            ));
            started = true;
        }
        if text[at.clone()] != *name {
            out.push(Problem::warning(
                at.clone(),
                format!("Instructions are written in upper case: {name}."),
                "casing",
            ));
        }
        let args = instruction.args();
        for word in args.iter().filter(|_| matches!(name, "ENV" | "LABEL" | "ARG")) {
            if let Some(i) = open_quote(&word.text) {
                let start = (word.span.start + i).min(word.span.end - 1);
                let start = (start..word.span.end).find(|i| text.is_char_boundary(*i)).unwrap_or(word.span.start);
                out.push(Problem::error(start..word.span.end, "Unclosed quote.", "unclosed-quote"));
            }
        }
        for flag in instruction.flags() {
            let word = flag.text.split('=').next().unwrap_or_default();
            if !known.flags.contains(&word) {
                let span = flag.span.start..flag.span.start + word.len();
                out.push(Problem::error(span, format!("{name} has no option `{word}`."), "unknown-flag"));
            } else if !flag.text.contains('=')
                && !matches!(word, "--link" | "--parents" | "--keep-git-dir" | "--unpack")
            {
                out.push(Problem::error(
                    flag.span.clone(),
                    format!("`{word}` needs a value: `{word}=…`."),
                    "flag-value",
                ));
            }
        }
        for flag in instruction.flags().iter().filter(|_| name == "HEALTHCHECK") {
            let Some((option, value)) = flag.text.split_once('=') else { continue };
            let fits = match option {
                "--retries" => value.parse::<u32>().is_ok(),
                _ => is_duration(value),
            };
            if !fits && !value.contains('$') {
                let span = flag.span.end.saturating_sub(value.len()).max(flag.span.start)..flag.span.end;
                let expected = if option == "--retries" { "a number" } else { "a duration such as `30s` or `1m30s`" };
                out.push(Problem::error(span, format!("`{option}` takes {expected}."), "flag-value"));
            }
        }
        if args.is_empty() {
            out.push(Problem::error(at, format!("{name} needs an argument."), "missing-argument"));
            continue;
        }
        let whole = args[0].span.start..args[args.len() - 1].span.end;
        // The exec form has to be JSON, or it silently becomes a shell command.
        let raw = &text[whole.clone()];
        if raw.starts_with('[') && matches!(name, "CMD" | "ENTRYPOINT" | "SHELL" | "RUN" | "VOLUME" | "COPY" | "ADD") {
            let joined: String = args.iter().map(|a| a.text.as_str()).collect::<Vec<_>>().join(" ");
            if serde_json::from_str::<Vec<String>>(&joined).is_err() && raw.ends_with(']') {
                let message = "The exec form is a JSON array: strings in double quotes, separated by commas.";
                out.push(Problem::warning(whole.clone(), message, "exec-form"));
            }
        } else if name == "SHELL" {
            out.push(Problem::error(whole.clone(), "SHELL takes a JSON array: `[\"/bin/sh\", \"-c\"]`.", "shell-form"));
        }
        match name {
            "FROM" => {
                started = true;
                last.clear();
                match args {
                    [_] => {}
                    [_, word, stage] if word.text.eq_ignore_ascii_case("as") => {
                        let name = stage.text.to_ascii_lowercase();
                        let valid = name.starts_with(|c: char| c.is_ascii_lowercase())
                            && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
                        if !valid && !name.contains('$') {
                            out.push(Problem::error(
                                stage.span.clone(),
                                "A stage name starts with a letter and has letters, digits, `-`, `_` and `.`.",
                                "stage-name",
                            ));
                        } else if stages.contains(&name) {
                            out.push(Problem::error(
                                stage.span.clone(),
                                format!("Another stage is named `{name}` already."),
                                "duplicate-stage",
                            ));
                        }
                        stages.push(name);
                    }
                    _ => {
                        let span = args[1].span.start..whole.end;
                        out.push(Problem::error(
                            span,
                            "FROM takes one image, or an image and `AS name`.",
                            "from-arguments",
                        ));
                    }
                }
            }
            "COPY" | "ADD" if !raw.starts_with('[') && !args.iter().any(|a| a.text.starts_with("<<")) => {
                if args.len() < 2 {
                    out.push(Problem::error(
                        whole,
                        format!("{name} needs a source and a destination."),
                        "missing-argument",
                    ));
                } else if args.len() > 2 {
                    let dest = &args[args.len() - 1];
                    let path = dest.text.trim_matches(['"', '\'']);
                    if !path.ends_with(['/', '\\', '.']) && !path.contains('$') {
                        out.push(Problem::warning(
                            dest.span.clone(),
                            "With several sources the destination is a folder: end it with `/`.",
                            "destination",
                        ));
                    }
                }
            }
            "ENV" if args.len() == 1 && !args[0].text.contains('=') => {
                out.push(Problem::error(whole, "ENV needs a value: `ENV name=value`.", "missing-value"));
            }
            "ENV" | "LABEL" if args[0].text.contains('=') => {
                for arg in args.iter().filter(|a| !a.text.contains('=')) {
                    out.push(Problem::error(
                        arg.span.clone(),
                        "Expected `name=value`: quote a value with blanks.",
                        "missing-value",
                    ));
                }
            }
            "EXPOSE" => {
                for port in args.iter().filter(|a| !is_port(a.text.trim_matches(['"', '\'']))) {
                    out.push(Problem::error(port.span.clone(), format!("Invalid port: `{}`.", port.text), "port"));
                }
            }
            "HEALTHCHECK" => {
                let kind = args[0].text.to_ascii_uppercase();
                if !matches!(kind.as_str(), "CMD" | "NONE") {
                    out.push(Problem::error(args[0].span.clone(), "Expected CMD or NONE.", "healthcheck"));
                } else if kind == "CMD" && args.len() < 2 {
                    out.push(Problem::error(
                        args[0].span.clone(),
                        "HEALTHCHECK CMD needs a command.",
                        "missing-argument",
                    ));
                }
            }
            "ONBUILD" => {
                let trigger = args[0].text.to_ascii_uppercase();
                if matches!(trigger.as_str(), "ONBUILD" | "FROM" | "MAINTAINER") {
                    out.push(Problem::error(args[0].span.clone(), format!("ONBUILD cannot run {trigger}."), "onbuild"));
                } else if !INSTRUCTIONS.iter().any(|k| k.name == trigger) {
                    out.push(Problem::error(
                        args[0].span.clone(),
                        format!("Unknown instruction: {trigger}."),
                        "unknown-instruction",
                    ));
                }
            }
            "STOPSIGNAL" | "USER" if args.len() > 1 => {
                let span = args[1].span.start..whole.end;
                out.push(Problem::error(span, format!("{name} takes one argument."), "extra-argument"));
            }
            "WORKDIR" if args.len() == 1 => {
                let path = args[0].text.trim_matches(['"', '\'']);
                let drive = path.as_bytes().get(1) == Some(&b':');
                if !path.starts_with(['/', '\\', '$', '%']) && !drive {
                    out.push(Problem::warning(
                        whole,
                        "A relative folder depends on the WORKDIR before it: use an absolute one.",
                        "relative-workdir",
                    ));
                }
            }
            "MAINTAINER" => out.push(Problem {
                deprecated: true,
                ..Problem::warning(
                    at.clone(),
                    "MAINTAINER is deprecated: use `LABEL org.opencontainers.image.authors=\"…\"`.",
                    "deprecated",
                )
            }),
            _ => {}
        }
        if let Some(name) = ["CMD", "ENTRYPOINT", "HEALTHCHECK"].into_iter().find(|n| *n == name) {
            if let Some(i) = last.iter().position(|(n, _)| *n == name) {
                let (_, before) = last.remove(i);
                out.push(Problem::warning(before, format!("Only the last {name} of a stage counts."), "overridden"));
            }
            last.push((name, at));
        }
    }
    if !instructions.is_empty()
        && !instructions.iter().any(|i| i.name == "FROM")
        && out.iter().all(|p| p.severity != Severity::Error)
    {
        out.push(Problem::error(
            instructions[0].name_span.clone(),
            "A Dockerfile needs a FROM instruction.",
            "no-from",
        ));
    }
    out.sort_by_key(|p| p.span.start);
    out
}

/// The names a file declares and where each is used: stages (`FROM … AS name`), `ARG` and `ENV` variables.
pub fn names(text: &str) -> Vec<Names> {
    let mut out: Vec<Names> = Vec::new();
    let instructions = parse(text);
    let mut declare = |name: &str, span: Span, kind: &'static str| {
        let same = |n: &&mut Names| n.name == name && n.kind == kind;
        match out.iter_mut().find(same) {
            Some(names) => names.declared.push(span),
            None => out.push(Names { name: name.to_owned(), kind, declared: vec![span], used: Vec::new() }),
        }
    };
    for instruction in &instructions {
        match (instruction.name.as_str(), instruction.args()) {
            ("FROM", [_, word, stage]) if word.text.eq_ignore_ascii_case("as") => {
                declare(&stage.text, stage.span.clone(), "stage");
            }
            ("ARG" | "ENV", args) => {
                let old_form = instruction.name == "ENV" && args.first().is_some_and(|a| !a.text.contains('='));
                for arg in args.iter().take(if old_form { 1 } else { args.len() }) {
                    let name = arg.text.split('=').next().unwrap_or_default();
                    if !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_') {
                        declare(name, arg.span.start..arg.span.start + name.len(), "variable");
                    }
                }
            }
            _ => {}
        }
    }
    for instruction in &instructions {
        let mut stage = |span: Span| {
            if let Some(n) =
                out.iter_mut().find(|n| n.kind == "stage" && n.name.eq_ignore_ascii_case(&text[span.clone()]))
            {
                n.used.push(span);
            }
        };
        if instruction.name == "FROM"
            && let Some(image) = instruction.args().first()
        {
            stage(image.span.clone());
        }
        for flag in instruction.flags() {
            if let Some(value) = flag.text.strip_prefix("--from=") {
                stage(flag.span.end - value.len()..flag.span.end);
            }
            // `--mount=type=bind,from=build`
            if flag.text.starts_with("--mount=")
                && let Some(i) = flag.text.find(",from=")
            {
                let start = flag.span.start + i + 6;
                let len = text[start..flag.span.end].find(',').unwrap_or(flag.span.end - start);
                stage(start..start + len);
            }
        }
        let span = instruction.span();
        let mut at = span.start;
        while let Some(i) = text[at..span.end].find('$') {
            let start = at + i + 1;
            let start = start + usize::from(text[start..span.end].starts_with('{'));
            let len = text[start..span.end]
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .unwrap_or(span.end - start);
            let name = &text[start..start + len];
            if let Some(n) = out.iter_mut().find(|n| n.kind == "variable" && n.name == name) {
                n.used.push(start..start + len);
            }
            at = start + len;
        }
    }
    out
}

fn item(label: &str, kind: ItemKind, about: Option<&str>, insert: String, replace: &Span) -> Item {
    Item {
        label: label.into(),
        kind,
        detail: None,
        documentation: about.map(str::to_owned),
        insert,
        replace: replace.clone(),
        deprecated: label == "MAINTAINER",
        required: false,
    }
}

pub fn complete(text: &str, offset: usize) -> Vec<Item> {
    let line = text[..offset].rfind('\n').map_or(0, |i| i + 1);
    let before = &text[line..offset];
    if before.trim_start().starts_with('#') {
        return Vec::new();
    }
    let instructions = parse(text);
    let current = instructions.iter().rev().find(|i| i.name_span.start <= offset);
    let word_start = offset - before.len() + before.rfind(|c: char| c.is_whitespace()).map_or(0, |i| i + 1);
    let word_end = offset + text[offset..].find(char::is_whitespace).unwrap_or(text.len() - offset);
    let replace = word_start..word_end;
    let on_name = current.is_none_or(|i| word_start <= i.name_span.start || i.span().end < line);
    if on_name && blank(&text[line..word_start]) {
        let rest = !blank(&text[word_end..line_end(text, word_end)]);
        // In the case the word is typed in.
        let lower = before.trim().starts_with(|c: char| c.is_ascii_lowercase());
        let all = INSTRUCTIONS.iter().map(|k| {
            let (name, usage) = match lower {
                true => (k.name.to_lowercase(), k.usage.replacen(k.name, &k.name.to_lowercase(), 1)),
                false => (k.name.to_owned(), k.usage.to_owned()),
            };
            item(&name, ItemKind::Keyword, Some(k.about), if rest { name.clone() } else { usage }, &replace)
        });
        return all.collect();
    }
    let Some(current) = current else { return Vec::new() };
    let typed = &text[word_start..offset];
    let variables = || names(text).into_iter().filter(|n| n.kind == "variable");
    if let Some(dollar) = typed.rfind('$') {
        let brace = typed[dollar + 1..].starts_with('{');
        let start = word_start + dollar + 1 + usize::from(brace);
        let len = text[start..].find(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).unwrap_or(text.len() - start);
        let close = if brace && !text[start + len..].starts_with(['}', ':']) { "\\}" } else { "" };
        let of =
            |n: Names| item(&n.name, ItemKind::Variable, None, format!("{}{close}", n.name), &(start..start + len));
        return variables().map(of).collect();
    }
    let stages =
        || names(text).into_iter().filter(|n| n.kind == "stage" && n.declared[0].start < current.name_span.start);
    if typed.starts_with("--from=") {
        let replace = word_start + 7..word_end;
        return stages()
            .map(|n| item(&n.name, ItemKind::Variable, Some("Build stage"), n.name.clone(), &replace))
            .collect();
    }
    let known = INSTRUCTIONS.iter().find(|k| k.name == current.name);
    if typed.starts_with('-') || typed.is_empty() && current.args().first().is_none_or(|a| a.span.start >= offset) {
        let flags = known.into_iter().flat_map(|k| k.flags);
        let mut items: Vec<Item> =
            flags.map(|f| item(f, ItemKind::Property, None, format!("{f}="), &replace)).collect();
        if typed.starts_with('-') {
            return items;
        }
        if current.name == "FROM" {
            items.extend(
                stages().map(|n| item(&n.name, ItemKind::Variable, Some("Build stage"), n.name.clone(), &replace)),
            );
        }
        return items;
    }
    match current.name.as_str() {
        "FROM" => {
            let first = current.args().first().is_none_or(|a| a.span.end >= offset);
            match first {
                true => stages()
                    .map(|n| item(&n.name, ItemKind::Variable, Some("Build stage"), n.name.clone(), &replace))
                    .collect(),
                false => vec![item("AS", ItemKind::Keyword, Some("Names the build stage."), "AS ".into(), &replace)],
            }
        }
        "HEALTHCHECK" => ["CMD", "NONE"].map(|w| item(w, ItemKind::Keyword, None, w.into(), &replace)).into(),
        _ => Vec::new(),
    }
}

pub fn hover(text: &str, offset: usize) -> Option<(Span, String)> {
    let instructions = parse(text);
    let on = instructions.iter().find(|i| i.name_span.start <= offset && offset <= i.name_span.end);
    if let Some(known) = on.and_then(|i| INSTRUCTIONS.iter().find(|k| k.name == i.name)) {
        let flags = match known.flags {
            [] => String::new(),
            flags => format!("\n\nOptions: `{}`", flags.join("`, `")),
        };
        return Some((on?.name_span.clone(), format!("**{}**\n\n{}{flags}", known.name, known.about)));
    }
    // A variable shows what it was declared with.
    let (names, span) = crate::names::at(names(text), offset)?;
    let declared = names.declared.iter().rfind(|d| d.start <= span.start)?;
    let line = text[..declared.start].rfind('\n').map_or(0, |i| i + 1);
    Some((span, format!("```dockerfile\n{}\n```", text[line..line_end(text, declared.start)].trim())))
}
