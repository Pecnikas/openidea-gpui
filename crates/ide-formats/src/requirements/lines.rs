//! The lines of a requirements file as pip reads them, each with its place in the text.

use super::{OWN_OPTIONS, known_option};
use crate::{Problem, Span};
use pep508_rs::VerbatimUrl;
use std::str::FromStr;

#[derive(Clone, Debug)]
pub struct Requirement {
    pub span: Span,
    /// As written, without its marker and options.
    pub text: String,
    pub parsed: pep508_rs::Requirement<VerbatimUrl>,
    pub hashed: bool,
}

#[derive(Clone, Debug)]
pub enum Entry {
    Requirement(Box<Requirement>),
    /// `-r file`, or with `limits` `-c file`.
    Include {
        name: String,
        span: Span,
        limits: bool,
    },
}

const ARCHIVES: [&str; 11] =
    [".whl", ".zip", ".tar", ".tar.gz", ".tgz", ".tar.bz2", ".tbz", ".tar.xz", ".txz", ".tar.lz", ".tlz"];

/// A logical line: lines ending in `\` are joined with the next, comments are left out.
struct Line {
    text: String,
    /// Where each byte of it, and its end, is in the file.
    origin: Vec<usize>,
}

impl Line {
    fn span(&self, from: usize, to: usize) -> Span {
        // The end is that of the last byte: the next one may be on another line.
        let end = if to > from { self.origin[to - 1] + 1 } else { self.origin[from] };
        self.origin[from]..end
    }
}

fn logical(text: &str) -> Vec<Line> {
    let mut out = Vec::new();
    let mut line = Line { text: String::new(), origin: Vec::new() };
    let mut start = if text.starts_with('\u{feff}') { 3 } else { 0 };
    for raw in text[start..].split_inclusive('\n') {
        let body = raw.trim_end_matches(['\n', '\r']);
        let comment = body.trim_start().starts_with('#');
        let joined = body.ends_with('\\') && !comment;
        let kept = if joined { &body[..body.len() - 1] } else { body };
        line.text.push_str(kept);
        line.origin.extend(start..start + kept.len());
        start += raw.len();
        if !joined {
            line.origin.push(start - raw.len() + kept.len());
            out.push(std::mem::replace(&mut line, Line { text: String::new(), origin: Vec::new() }));
        }
    }
    line.origin.push(text.len());
    out.push(line);
    for line in &mut out {
        let bytes = line.text.as_bytes();
        let comment = (0..bytes.len()).find(|&i| bytes[i] == b'#' && (i == 0 || bytes[i - 1].is_ascii_whitespace()));
        let end = line.text[..comment.unwrap_or(line.text.len())].trim_end().len();
        line.text.truncate(end);
        line.origin.truncate(end + 1);
    }
    out
}

pub fn entries(text: &str) -> (Vec<Entry>, Vec<Problem>) {
    let (mut out, mut problems) = (Vec::new(), Vec::new());
    for line in logical(text).iter().filter(|l| !l.text.trim().is_empty()) {
        let from = line.text.len() - line.text.trim_start().len();
        if line.text[from..].starts_with('-') {
            option(line, from, &mut out, &mut problems);
        } else {
            requirement(line, from, &mut out, &mut problems);
        }
    }
    (out, problems)
}

fn option(line: &Line, from: usize, out: &mut Vec<Entry>, problems: &mut Vec<Problem>) {
    let written = &line.text[from..];
    let long = written.starts_with("--");
    // `--name value`, `--name=value`, `-r value`, `-rvalue`
    let end = if long { written.find(['=', ' ', '\t']).unwrap_or(written.len()) } else { 2.min(written.len()) };
    let name = written.get(..end).unwrap_or(written);
    let rest = written.get(end..).unwrap_or_default();
    let value = rest.strip_prefix('=').unwrap_or(rest).trim_start();
    let at = from + written.len() - value.len();
    let whole = line.span(from, from + name.len());
    let mut error = |span: Span, message: String| problems.push(Problem::error(span, message, "option"));
    match known_option(name) {
        Err(meant) => {
            let hint = meant.map(|m| format!(" Did you mean {m}?")).unwrap_or_default();
            error(whole, format!("pip has no option {name} for requirements files.{hint}"));
        }
        Ok(true) if value.is_empty() => error(whole, format!("{name} needs a value.")),
        // Other options may follow one that takes nothing.
        Ok(false) if !value.is_empty() && !value.starts_with('-') => {
            error(line.span(at, line.text.len()), format!("{name} takes no value."));
        }
        Ok(_) => {
            let limits = matches!(name, "-c" | "--constraint");
            if limits || matches!(name, "-r" | "--requirement") {
                let name = value.trim_matches(['"', '\'']).to_owned();
                out.push(Entry::Include { name, span: line.span(at, line.text.len()), limits });
            }
        }
    }
}

/// Whether a line names an archive, a folder or a URL rather than a package.
fn is_location(text: &str) -> bool {
    let first = text.split([' ', ';', '[']).next().unwrap_or_default();
    let archive = ARCHIVES.iter().any(|ext| first.to_ascii_lowercase().ends_with(ext));
    let named = first.contains('@') || text[first.len()..].trim_start().starts_with('@');
    text.starts_with(['.', '/', '~', '\\'])
        || !named && (archive || first.contains("://") || first.contains(['/', '\\']))
}

fn requirement(line: &Line, from: usize, out: &mut Vec<Entry>, problems: &mut Vec<Problem>) {
    let written = &line.text[from..];
    // Its own options come last: ` --hash=sha256:…`.
    let options = [" -", "\t-"].iter().filter_map(|m| written.find(m)).min().unwrap_or(written.len());
    let spec = written[..options].trim_end();
    let mut hashed = false;
    let mut at = options;
    for word in written[options..].split_inclusive([' ', '\t']) {
        let start = from + at;
        at += word.len();
        let word = word.trim();
        let name = word.split('=').next().unwrap_or_default();
        if !word.starts_with('-') || word.len() < 2 {
            continue;
        }
        let span = line.span(start, start + word.len());
        if !OWN_OPTIONS.contains(&name) && !name.starts_with("-C") {
            let message = format!("{name} can't follow a requirement; pip options go on a line of their own.");
            problems.push(Problem::error(span, message, "option"));
        } else if name == "--hash" {
            hashed = true;
            if let Some(message) = bad_hash(word) {
                problems.push(Problem::error(span, message, "hash"));
            }
        }
    }
    if is_location(spec) || spec.contains("${") {
        return;
    }
    let span = line.span(from, from + spec.len());
    if let Some(end) = bad_end(spec) {
        let message = "The name of a package or an extra ends with a letter or a digit.";
        problems.push(Problem::error(line.span(from + end - 1, from + end), message, "requirement"));
        return;
    }
    // It also counts one byte for each character.
    let plain = |c: char| if c.is_ascii() { c.to_string() } else { "?".repeat(c.len_utf8()) };
    let read = |spec: &str| {
        let spec: String = spec.chars().map(plain).collect();
        pep508_rs::Requirement::<VerbatimUrl>::from_str(&spec)
    };
    // pip allows a comma after the last version.
    let (versions, marker) = spec.split_at(spec.find(';').unwrap_or(spec.len()));
    let parsed = read(spec).or_else(|error| match versions.trim_end().strip_suffix(',') {
        Some(versions) if versions.contains(['<', '>', '=']) => read(&format!("{versions} {marker}")),
        _ => Err(error),
    });
    match parsed {
        Ok(parsed) => {
            let text = spec.split(';').next().unwrap_or_default().trim_end().to_owned();
            out.push(Entry::Requirement(Box::new(Requirement { span, text, parsed, hashed })));
        }
        // `===` compares any text.
        Err(_) if spec.contains("===") => {}
        Err(error) => {
            let (from_, to, message) = explain(spec).unwrap_or_else(|| {
                let mut start = error.start.min(spec.len());
                while !spec.is_char_boundary(start) {
                    start -= 1;
                }
                let end = (error.start + error.len).min(spec.len());
                // Something missing at the end is shown on the last character.
                let start =
                    if start >= spec.len() { spec.char_indices().next_back().map_or(0, |(i, _)| i) } else { start };
                let message = error.message.to_string();
                let found = spec[start..].chars().next().filter(|c| !c.is_ascii());
                let message = found.map_or(message.clone(), |c| message.replace("`?`", &format!("`{c}`")));
                (start, end.max(start + 1).min(spec.len()), sentence(&message))
            });
            let mut to = to;
            while !spec.is_char_boundary(to) {
                to += 1;
            }
            problems.push(Problem::error(line.span(from + from_, from + to), message, "requirement"));
        }
    }
}

/// The end of a package's name, or of an extra's, that ends in punctuation: the parser panics over one.
fn bad_end(spec: &str) -> Option<usize> {
    let named = |from: usize| {
        let rest = &spec[from..];
        from + rest.find(|c: char| !(c.is_ascii_alphanumeric() || "-_.".contains(c))).unwrap_or(rest.len())
    };
    let bad = |end: usize| spec[..end].ends_with(['-', '_', '.']).then_some(end);
    let versions = &spec[..spec.find([';', '@']).unwrap_or(spec.len())];
    let extras =
        versions.find('[').map_or(0..0, |from| from + 1..versions.find(']').unwrap_or(versions.len()).max(from + 1));
    let starts = std::iter::once(0).chain(spec[extras.clone()].split(',').scan(extras.start, |at, extra| {
        let start = *at + (extra.len() - extra.trim_start().len());
        *at += extra.len() + 1;
        Some(start)
    }));
    let ends = starts.map(named).chain(spec.match_indices("extra").filter_map(|(i, _)| {
        // `extra == 'name'`
        let quoted = spec[i + 5..].trim_start().trim_start_matches(['=', '!']).trim_start();
        let from = spec.len() - quoted.strip_prefix(['\'', '"'])?.len();
        Some(named(from))
    }));
    ends.into_iter().find_map(bad)
}

fn sentence(message: &str) -> String {
    // The parser draws where the mistake is below its message.
    let message = message.lines().next().unwrap_or_default().trim_end_matches(['.', ':']);
    let message = message.replace("found ``", "found nothing").replace("end of dependency specification", "the end");
    let mut chars = message.chars();
    let first = chars.next().map(|c| c.to_uppercase().collect::<String>()).unwrap_or_default();
    format!("{first}{}.", chars.as_str())
}

fn bad_hash(word: &str) -> Option<String> {
    let (_, value) = word.split_once('=')?;
    let Some((algorithm, digest)) = value.split_once(':') else {
        return Some("A hash is written --hash=sha256:<digest>.".to_owned());
    };
    let length = match algorithm {
        "sha256" => 64,
        "sha384" => 96,
        "sha512" => 128,
        _ => return Some(format!("pip accepts sha256, sha384 and sha512, not {algorithm}.")),
    };
    (digest.len() != length || !digest.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| format!("A {algorithm} digest has {length} hexadecimal digits."))
}

/// The mistakes people make, by what the parser can't say about them: the bytes they are at and what to write.
fn explain(spec: &str) -> Option<(usize, usize, String)> {
    let name = spec.find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))).unwrap_or(spec.len());
    if name == 0 {
        return None;
    }
    let after = &spec[name..];
    let extras = if after.starts_with('[') { after.find(']')? + 1 } else { 0 };
    let after = &after[extras..];
    let at = spec.len() - after.trim_start().len();
    let rest = &spec[at..];
    let package = &spec[..name];
    let version = |skip: usize| rest[skip..].trim_start().split([';', ' ', ',']).next().unwrap_or_default().to_owned();
    let operator = |len: usize, right: &str| {
        Some((at, at + len, format!("There is no operator {}; write {package}{right}{}.", &rest[..len], version(len))))
    };
    if rest.starts_with("=>") {
        return operator(2, ">=");
    }
    if rest.starts_with("=<") {
        return operator(2, "<=");
    }
    if rest.starts_with("~>") {
        return operator(2, "~=");
    }
    if rest.starts_with('=') && !rest.starts_with("==") {
        return operator(1, "==");
    }
    if rest.starts_with('^') || rest.starts_with('~') && !rest.starts_with("~=") {
        let message = format!("{} is an operator of Poetry and npm; pip has ~= and >=.", &rest[..1]);
        return Some((at, at + 1, message));
    }
    if rest.starts_with('@') && rest[1..].trim_start().starts_with(|c: char| c.is_ascii_digit()) {
        return Some((at, at + 1, format!("A version comes after ==; write {package}=={}.", version(1))));
    }
    if rest.starts_with(|c: char| c.is_ascii_digit()) && at > name + extras {
        let version = version(0);
        return Some((at, at + version.len(), format!("A version needs an operator; write {package}=={version}.")));
    }
    None
}
