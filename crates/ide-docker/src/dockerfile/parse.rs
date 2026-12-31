//! Splits a Dockerfile into instructions the way BuildKit's parser does (`frontend/dockerfile/parser`): parser
//! directives, line continuations with the chosen escape character, comments inside an instruction, flags, JSON and
//! shell forms, heredocs. Every piece keeps its place in the source.

use super::expand;
use std::sync::Arc;

/// A byte range.
pub type Span = std::ops::Range<usize>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Add,
    Arg,
    Cmd,
    Copy,
    Entrypoint,
    Env,
    Expose,
    From,
    Healthcheck,
    Label,
    Maintainer,
    Onbuild,
    Run,
    Shell,
    Stopsignal,
    User,
    Volume,
    Workdir,
}

impl Kind {
    pub const ALL: [Self; 18] = [
        Self::From,
        Self::Run,
        Self::Copy,
        Self::Add,
        Self::Arg,
        Self::Env,
        Self::Workdir,
        Self::Cmd,
        Self::Entrypoint,
        Self::Expose,
        Self::User,
        Self::Volume,
        Self::Label,
        Self::Healthcheck,
        Self::Shell,
        Self::Stopsignal,
        Self::Onbuild,
        Self::Maintainer,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Add => "ADD",
            Self::Arg => "ARG",
            Self::Cmd => "CMD",
            Self::Copy => "COPY",
            Self::Entrypoint => "ENTRYPOINT",
            Self::Env => "ENV",
            Self::Expose => "EXPOSE",
            Self::From => "FROM",
            Self::Healthcheck => "HEALTHCHECK",
            Self::Label => "LABEL",
            Self::Maintainer => "MAINTAINER",
            Self::Onbuild => "ONBUILD",
            Self::Run => "RUN",
            Self::Shell => "SHELL",
            Self::Stopsignal => "STOPSIGNAL",
            Self::User => "USER",
            Self::Volume => "VOLUME",
            Self::Workdir => "WORKDIR",
        }
    }

    pub fn of(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.name().eq_ignore_ascii_case(word))
    }

    fn takes_heredoc(self) -> bool {
        matches!(self, Self::Add | Self::Copy | Self::Run)
    }
}

/// The text of an instruction with its continuations joined, and where each piece of it stands in the source.
#[derive(Debug, Default)]
pub struct Logical {
    pub text: String,
    /// `(offset in text, offset in the source)` of each joined line, in order.
    pieces: Vec<(usize, usize)>,
}

impl Logical {
    fn push(&mut self, line: &str, source: usize) {
        self.pieces.push((self.text.len(), source));
        self.text.push_str(line);
    }

    fn source(&self, at: usize) -> usize {
        let i = self.pieces.partition_point(|p| p.0 <= at).saturating_sub(1);
        self.pieces.get(i).map_or(0, |(logical, source)| source + (at - logical))
    }

    /// The source range of `span`, which can take in the line breaks between its ends.
    pub fn span(&self, span: &Span) -> Span {
        let start = self.source(span.start);
        if span.is_empty() { start..start } else { start..self.source(span.end - 1) + 1 }
    }

    /// The offset in the text for the source offset `at`; the end of the piece before it for a place that is not part
    /// of the text (a comment, a continuation character).
    pub fn locate(&self, at: usize) -> usize {
        let i = self.pieces.partition_point(|p| p.1 <= at).saturating_sub(1);
        let Some(&(logical, source)) = self.pieces.get(i) else { return 0 };
        let end = self.pieces.get(i + 1).map_or(self.text.len(), |p| p.0);
        (logical + at.saturating_sub(source)).min(end)
    }
}

/// A parser directive: `# syntax=docker/dockerfile:1`.
#[derive(Clone, Debug)]
pub struct Directive {
    pub name: String,
    pub value: String,
    pub name_at: Span,
    pub value_at: Span,
}

/// An argument, at a range of the instruction's [`Logical`] text (inside the quotes for the JSON form).
#[derive(Clone, Debug)]
pub struct Word {
    pub text: String,
    pub at: Span,
}

#[derive(Clone, Debug)]
pub struct Flag {
    /// Without the dashes.
    pub name: String,
    pub value: Option<String>,
    pub at: Span,
    /// With the dashes.
    pub name_at: Span,
    pub value_at: Option<Span>,
}

/// One name of `ARG`, `ENV` or `LABEL`.
#[derive(Clone, Debug)]
pub struct Pair {
    pub key: Word,
    pub value: Option<Word>,
    /// `ENV name value`, without the equals sign.
    pub legacy: bool,
}

#[derive(Clone, Debug)]
pub struct Heredoc {
    pub name: String,
    /// The name is not quoted: variables in the body are expanded.
    pub expand: bool,
    pub chomp: bool,
    /// The word (`<<EOF`) in the instruction's text.
    pub at: Span,
    /// The body in the source, without the closing line.
    pub body: Span,
    pub closed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Form {
    /// Words or a shell command.
    Plain,
    Json,
    /// A JSON array holding something other than strings.
    JsonNotStrings,
}

#[derive(Clone, Debug)]
pub struct Instruction {
    /// `None`: not a Dockerfile instruction.
    pub kind: Option<Kind>,
    pub code: Arc<Logical>,
    pub name: Span,
    pub flags: Vec<Flag>,
    /// Everything after the flags.
    pub rest: Span,
    pub words: Vec<Word>,
    /// The names of `ARG`, `ENV` and `LABEL`.
    pub pairs: Vec<Pair>,
    pub form: Form,
    pub heredocs: Vec<Heredoc>,
    /// The instruction of `ONBUILD`.
    pub trigger: Option<Box<Instruction>>,
    /// The source range, heredocs included, without the last line break.
    pub span: Span,
    /// Blank lines inside the instruction, in the source.
    pub blanks: Vec<Span>,
    /// The comment lines right above, without `#`.
    pub comments: Vec<String>,
}

impl Instruction {
    pub fn is(&self, kind: Kind) -> bool {
        self.kind == Some(kind)
    }

    pub fn word(&self, at: &Span) -> &str {
        &self.code.text[at.clone()]
    }

    /// The source range of a piece of the instruction's text.
    pub fn at(&self, span: &Span) -> Span {
        self.code.span(span)
    }

    pub fn flag(&self, name: &str) -> Option<&Flag> {
        self.flags.iter().find(|f| f.name == name)
    }

    /// The instruction as written, on one line.
    pub fn line(&self) -> &str {
        self.code.text.trim()
    }
}

#[derive(Clone, Debug)]
pub struct Document {
    pub source: Arc<str>,
    pub directives: Vec<Directive>,
    pub escape: char,
    pub instructions: Vec<Instruction>,
    /// `# syntax=` and `# escape=` below the place where they count.
    pub late_directives: Vec<(String, Span)>,
    /// The end of the lines where a parser directive still counts.
    pub directives_end: usize,
}

struct Lines<'a> {
    text: &'a str,
    at: usize,
}

impl<'a> Iterator for Lines<'a> {
    /// The line without its line break, where it starts and where the next one does.
    type Item = (&'a str, usize, usize);

    fn next(&mut self) -> Option<Self::Item> {
        let rest = &self.text[self.at..];
        if rest.is_empty() {
            return None;
        }
        let len = rest.find('\n').map_or(rest.len(), |i| i + 1);
        let start = self.at;
        self.at += len;
        Some((rest[..len].trim_end_matches(['\r', '\n']), start, self.at))
    }
}

fn is_comment(line: &str) -> bool {
    line.trim_start().starts_with('#')
}

/// `line` without its continuation character, when it ends with one that is not escaped itself.
fn continued(line: &str, escape: char) -> Option<&str> {
    let kept = line.trim_end_matches([' ', '\t']).strip_suffix(escape)?;
    (!kept.ends_with(escape)).then_some(kept)
}

/// `name = value` of a directive comment, without its `#`: the ranges of the name and the value.
fn directive(comment: &str) -> Option<(Span, Span)> {
    let start = comment.len() - comment.trim_start().len();
    let body = &comment[start..];
    let len = body.bytes().position(|c| !c.is_ascii_alphanumeric()).unwrap_or(body.len());
    if !body.starts_with(|c: char| c.is_ascii_alphabetic()) {
        return None;
    }
    let value = body[len..].trim_start().strip_prefix('=')?;
    let from = comment.len() - value.trim_start().len();
    let to = comment.trim_end().len();
    (from < to).then_some((start..start + len, from..to))
}

pub fn parse(text: &str) -> Document {
    let mut doc = Document {
        source: text.into(),
        directives: Vec::new(),
        escape: '\\',
        instructions: Vec::new(),
        late_directives: Vec::new(),
        directives_end: 0,
    };
    let bom = if text.starts_with('\u{feff}') { '\u{feff}'.len_utf8() } else { 0 };
    let mut lines = Lines { text, at: bom };
    let mut in_directives = true;
    let mut comments = Vec::new();
    while let Some((line, start, next)) = lines.next() {
        let lead = line.len() - line.trim_start().len();
        let (body, body_at) = (&line[lead..], start + lead);
        if let Some(comment) = body.strip_prefix('#') {
            let found = directive(comment)
                .map(|(name, value)| (comment[name.clone()].to_lowercase(), name, value))
                .filter(|(name, ..)| ["syntax", "escape", "check"].contains(&name.as_str()));
            let at = body_at + 1;
            // BuildKit also reads `# check=` above an instruction.
            if let Some((text, name, value)) = found.as_ref().filter(|(n, ..)| !in_directives && n != "check") {
                doc.late_directives.push((text.clone(), at + name.start..at + value.end));
            }
            if let Some((name_text, name, value)) = found.filter(|_| in_directives) {
                let repeated = doc.directives.iter().any(|d| d.name == name_text);
                if name_text == "escape" && !repeated && matches!(&comment[value.clone()], "\\" | "`") {
                    doc.escape = comment[value.clone()].chars().next().unwrap_or('\\');
                }
                doc.directives.push(Directive {
                    name: name_text,
                    value: comment[value.clone()].to_owned(),
                    name_at: at + name.start..at + name.end,
                    value_at: at + value.start..at + value.end,
                });
                doc.directives_end = next;
            } else {
                in_directives = false;
                match comment.trim() {
                    "" => comments.clear(),
                    comment => comments.push(comment.to_owned()),
                }
            }
            continue;
        }
        in_directives = false;
        let mut code = Logical::default();
        let mut open = match continued(body, doc.escape) {
            Some(kept) => {
                code.push(kept, body_at);
                true
            }
            None if body.is_empty() => {
                continue;
            }
            None => {
                code.push(body, body_at);
                false
            }
        };
        let mut end = start + line.len();
        let mut blanks = Vec::new();
        while open {
            let Some((line, start, _)) = lines.next() else { break };
            end = start + line.len();
            if is_comment(line) {
                continue;
            }
            if line.trim().is_empty() {
                blanks.push(start..end);
                continue;
            }
            let kept = continued(line, doc.escape);
            open = kept.is_some();
            code.push(kept.unwrap_or(line), start);
        }
        if code.text.trim().is_empty() {
            continue;
        }
        let code = Arc::new(code);
        let whole = 0..code.text.len();
        let mut ins = instruction(&code, whole, doc.escape);
        let holder = match &mut ins.trigger {
            Some(trigger) => trigger.as_mut(),
            None => &mut ins,
        };
        if holder.kind.is_some_and(Kind::takes_heredoc) && holder.form != Form::Json && code.text.contains("<<") {
            for mut heredoc in heredocs(&code.text) {
                heredoc.body = lines.at..lines.at;
                for (line, start, next) in lines.by_ref() {
                    end = start + line.len();
                    let word = if heredoc.chomp { line.trim_start_matches('\t') } else { line };
                    if word == heredoc.name {
                        heredoc.closed = true;
                        break;
                    }
                    heredoc.body.end = next;
                }
                holder.heredocs.push(heredoc);
            }
        }
        ins.span = body_at..end;
        ins.blanks = blanks;
        ins.comments = std::mem::take(&mut comments);
        doc.instructions.push(ins);
    }
    doc
}

/// The instruction at `within` of `code`.
fn instruction(code: &Arc<Logical>, within: Span, escape: char) -> Instruction {
    let text = &code.text;
    let within = trim(text, within);
    let name_end = text[within.clone()].find(is_blank).map_or(within.end, |i| within.start + i);
    let name = within.start..name_end;
    let kind = Kind::of(&text[name.clone()]);
    let (flags, rest) = flags(text, name_end..within.end, escape);
    let rest = trim(text, rest);
    let mut ins = Instruction {
        kind,
        code: code.clone(),
        name,
        flags,
        rest: rest.clone(),
        words: Vec::new(),
        pairs: Vec::new(),
        form: Form::Plain,
        heredocs: Vec::new(),
        trigger: None,
        span: 0..0,
        blanks: Vec::new(),
        comments: Vec::new(),
    };
    let word = |at: Span| Word { text: text[at.clone()].to_owned(), at };
    let Some(kind) = kind.filter(|_| !rest.is_empty()) else { return ins };
    match kind {
        Kind::From | Kind::Expose => ins.words = split(text, rest).map(word).collect(),
        Kind::Copy | Kind::Add | Kind::Volume => {
            (ins.form, ins.words) = json(text, rest.clone());
            if ins.form == Form::Plain {
                ins.words = split(text, rest).map(word).collect();
            }
        }
        Kind::Run | Kind::Cmd | Kind::Entrypoint | Kind::Shell => {
            (ins.form, ins.words) = json(text, rest.clone());
            if ins.form == Form::Plain {
                ins.words = vec![word(rest)];
            }
        }
        Kind::Healthcheck => {
            let end = text[rest.clone()].find(char::is_whitespace).map_or(rest.end, |i| rest.start + i);
            let command = trim(text, end..rest.end);
            ins.words.push(word(rest.start..end));
            if !command.is_empty() {
                let (form, words) = json(text, command.clone());
                ins.form = form;
                match form {
                    Form::Plain => ins.words.push(word(command)),
                    _ => ins.words.extend(words),
                }
            }
        }
        Kind::Workdir | Kind::User | Kind::Stopsignal | Kind::Maintainer => ins.words = vec![word(rest)],
        Kind::Onbuild => ins.trigger = Some(Box::new(instruction(code, rest, escape))),
        Kind::Arg | Kind::Env | Kind::Label => {
            ins.words = quoted_words(text, rest.clone(), escape).into_iter().map(word).collect();
            let legacy = kind != Kind::Arg && ins.words.first().is_some_and(|w| !w.text.contains('='));
            if legacy {
                let end = text[rest.clone()].find(is_blank).map_or(rest.end, |i| rest.start + i);
                let value = trim(text, end..rest.end);
                ins.pairs.push(Pair {
                    key: word(rest.start..end),
                    value: (!value.is_empty()).then(|| word(value)),
                    legacy: true,
                });
            } else {
                ins.pairs.extend(ins.words.iter().map(|w| {
                    let eq = w.text.find('=').map(|i| w.at.start + i);
                    Pair {
                        key: word(w.at.start..eq.unwrap_or(w.at.end)),
                        value: eq.map(|eq| word(eq + 1..w.at.end)),
                        legacy: false,
                    }
                }));
            }
        }
    }
    ins
}

/// What separates words outside quotes.
pub(super) fn is_blank(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\u{b}' | '\u{c}' | '\r')
}

fn trim(text: &str, span: Span) -> Span {
    let part = &text[span.clone()];
    let start = span.start + (part.len() - part.trim_start().len());
    if start >= span.end { span.end..span.end } else { start..start + part.trim().len() }
}

fn split(text: &str, span: Span) -> impl Iterator<Item = Span> {
    let part = &text[span.clone()];
    let base = part.as_ptr() as usize;
    let at = move |w: &str| span.start + (w.as_ptr() as usize - base);
    part.split(is_blank).filter(|w| !w.is_empty()).map(move |w| at(w)..at(w) + w.len())
}

/// Words split at blanks outside quotes; quotes and escapes stay part of the word.
fn quoted_words(text: &str, span: Span, escape: char) -> Vec<Span> {
    let mut words = Vec::new();
    let (mut start, mut quote) = (None, None);
    let mut chars = text[span.clone()].char_indices().map(|(i, c)| (span.start + i, c));
    while let Some((i, c)) = chars.next() {
        match quote {
            Some(q) => {
                if c == q {
                    quote = None;
                } else if c == escape && q != '\'' {
                    chars.next();
                }
            }
            None if c.is_whitespace() => {
                if let Some(start) = start.take() {
                    words.push(start..i);
                }
            }
            None => {
                start.get_or_insert(i);
                if c == '"' || c == '\'' {
                    quote = Some(c);
                } else if c == escape {
                    chars.next();
                }
            }
        }
    }
    words.extend(start.map(|start| start..span.end));
    words
}

/// The `--flags` at the start of `span`, and what is left of it.
fn flags(text: &str, span: Span, escape: char) -> (Vec<Flag>, Span) {
    let mut flags = Vec::new();
    let mut at = span.start;
    loop {
        at = span.end - text[at..span.end].trim_start().len();
        if !text[at..span.end].starts_with("--") {
            return (flags, at..span.end);
        }
        let start = at;
        let (mut value, mut quote, mut end) = (String::new(), None, span.end);
        let mut chars = text[start..span.end].char_indices();
        while let Some((i, c)) = chars.next() {
            match quote {
                Some(q) if c == q => quote = None,
                None if c.is_whitespace() => {
                    end = start + i;
                    break;
                }
                None if c == '"' || c == '\'' => quote = Some(c),
                _ if c == escape => value.extend(chars.next().map(|(_, c)| c)),
                _ => value.push(c),
            }
        }
        at = end;
        if value == "--" {
            return (flags, at..span.end);
        }
        let eq = text[start..end].find('=').map(|i| start + i);
        let (name, value) = match value.split_once('=') {
            Some((name, value)) => (name.to_owned(), Some(value.to_owned())),
            None => (value, None),
        };
        flags.push(Flag {
            name: name.trim_start_matches("--").to_owned(),
            value,
            at: start..end,
            name_at: start..eq.unwrap_or(end),
            value_at: eq.map(|eq| eq + 1..end),
        });
    }
}

/// The strings of the JSON array at `span`; [`Form::Plain`] when it is not one.
fn json(text: &str, span: Span) -> (Form, Vec<Word>) {
    let part = &text[span.clone()];
    if !part.starts_with('[') {
        return (Form::Plain, Vec::new());
    }
    let Ok(items) = serde_json::from_str::<Vec<serde_json::Value>>(part) else { return (Form::Plain, Vec::new()) };
    let Some(items) = items.iter().map(|v| v.as_str().map(str::to_owned)).collect::<Option<Vec<_>>>() else {
        return (Form::JsonNotStrings, Vec::new());
    };
    let mut places = Vec::new();
    let mut open = None;
    let mut chars = part.char_indices();
    while let Some((i, c)) = chars.next() {
        match (open, c) {
            (Some(start), '"') => {
                places.push(span.start + start..span.start + i);
                open = None;
            }
            (Some(_), '\\') => {
                chars.next();
            }
            (None, '"') => open = Some(i + 1),
            _ => {}
        }
    }
    (Form::Json, items.into_iter().zip(places).map(|(text, at)| Word { text, at }).collect())
}

/// The heredocs opened in an instruction's text.
fn heredocs(text: &str) -> Vec<Heredoc> {
    let mut found = Vec::new();
    // BuildKit reads heredoc words with `\`, whatever the escape directive says.
    for at in expand::shell_words(text) {
        let word = &text[at.clone()];
        let after = word.trim_start_matches(|c: char| c.is_ascii_digit());
        let Some(after) = after.strip_prefix("<<") else { continue };
        let (chomp, raw) = after.strip_prefix('-').map_or((false, after), |r| (true, r));
        let raw = raw.trim_start();
        if raw.is_empty() || raw.contains('<') {
            continue;
        }
        let name: String = expand::unquote(raw);
        let expand = !raw.contains(['"', '\'']);
        found.push(Heredoc { name, expand, chomp, at, body: 0..0, closed: false });
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str) -> Vec<String> {
        parse(text).instructions[0].words.iter().map(|w| w.text.clone()).collect()
    }

    #[test]
    fn continuations_and_comments_are_joined_and_keep_their_place() {
        let text = "RUN a \\\n  # why\n  && b \\  \n\n  && c\nUSER me\n";
        let doc = parse(text);
        assert_eq!(doc.instructions.len(), 2);
        let run = &doc.instructions[0];
        assert_eq!(run.code.text, "RUN a   && b   && c");
        let c = run.code.text.find("c").unwrap();
        assert_eq!(&text[run.at(&(c..c + 1))], "c");
        assert_eq!(run.blanks.len(), 1);
        assert_eq!(run.code.locate(text.find("&& c").unwrap()), run.code.text.find("&& c").unwrap());
        assert_eq!(&text[doc.instructions[1].span.clone()], "USER me");
    }

    #[test]
    fn a_doubled_escape_does_not_continue_the_line() {
        assert_eq!(parse("RUN dir C:\\\\\nUSER me").instructions.len(), 2);
    }

    #[test]
    fn the_escape_directive_changes_the_continuation() {
        let doc = parse("# escape=`\nFROM win\nCOPY a C:\\\nRUN x `\n  y\n");
        assert_eq!(doc.escape, '`');
        assert_eq!(doc.instructions.len(), 3);
        assert_eq!(doc.instructions[1].words[1].text, "C:\\");
        // After another comment it is only a comment.
        assert_eq!(parse("# hello\n# escape=`\nFROM a").escape, '\\');
    }

    #[test]
    fn heredocs_take_their_bodies() {
        let text = "COPY <<a.txt <<-'b c' /dst/\none\na.txt\n\ttwo\n\tb c\nRUN cat << EOF\nFROM no\nEOF\nUSER x";
        let doc = parse(text);
        assert_eq!(doc.instructions.len(), 3);
        let docs = &doc.instructions[0].heredocs;
        assert_eq!(docs.len(), 2);
        assert_eq!((&text[docs[0].body.clone()], docs[0].expand), ("one\n", true));
        assert_eq!((&text[docs[1].body.clone()], docs[1].expand, docs[1].chomp), ("\ttwo\n", false, true));
        assert_eq!(&text[doc.instructions[1].heredocs[0].body.clone()], "FROM no\n");
        assert!(!parse("RUN <<EOF\nx\n").instructions[0].heredocs[0].closed);
        assert!(parse("RUN [\"cat\", \"<<EOF\"]").instructions[0].heredocs.is_empty());
    }

    #[test]
    fn flags_end_at_the_first_other_word() {
        let doc = parse("COPY --from=build --chown=\"a b\" --link src --not-a-flag dst");
        let copy = &doc.instructions[0];
        assert_eq!(copy.flags.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["from", "chown", "link"]);
        assert_eq!(copy.flags[1].value.as_deref(), Some("a b"));
        assert_eq!(copy.words.len(), 3);
    }

    #[test]
    fn json_and_shell_forms() {
        assert_eq!(words(r#"CMD ["a b", "c\"d"]"#), ["a b", "c\"d"]);
        assert_eq!(words("CMD ['a']"), ["['a']"]);
        assert_eq!(parse("CMD [1]").instructions[0].form, Form::JsonNotStrings);
        assert_eq!(words("COPY [\"a b\", \"/c\"]"), ["a b", "/c"]);
    }

    #[test]
    fn env_pairs() {
        let doc = parse("ENV A=1 B=\"x y\" C=a\\ b\nENV LEGACY some value");
        let pairs = |i: usize| -> Vec<(String, Option<String>)> {
            let ins: &Instruction = &doc.instructions[i];
            ins.pairs.iter().map(|p| (p.key.text.clone(), p.value.as_ref().map(|v| v.text.clone()))).collect()
        };
        assert_eq!(pairs(0)[1], ("B".into(), Some("\"x y\"".into())));
        assert_eq!(pairs(0)[2].1.as_deref(), Some("a\\ b"));
        assert_eq!(pairs(1), [("LEGACY".into(), Some("some value".into()))]);
    }
}
