//! Build output as messages with their places in the project.

pub(super) mod folders;
pub(super) mod parse;

use super::{BuildMessage, DIAGNOSTICS_SOURCE};
use crate::compile::plans::android::AndroidSources;
use ide_core::{Diagnostic, Pos, Range};
use parse::{ColUnit, Format, OutputParser, RawMessage};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

// ---------------------------------------------------------------- running

/// Project paths as the UI knows them: compilers may print the canonical path
/// (`/private/tmp/…` for `/tmp/…`).
pub(super) struct PathMap {
    pub(super) root: PathBuf,
    pub(super) canonical: Option<PathBuf>,
}

impl PathMap {
    pub(super) fn new(root: &Path) -> Self {
        let canonical = dunce::canonicalize(root).ok().filter(|c| c != root);
        PathMap { root: root.to_path_buf(), canonical }
    }

    pub(super) fn resolve(&self, printed: &str, cwd: &Path, base: Option<&str>) -> PathBuf {
        let p = Path::new(printed);
        let abs = if p.is_absolute() {
            p.to_path_buf()
        } else {
            // rustc prints workspace members' files relative to the workspace root, above
            // the member's manifest directory (`base`) when a member is built on its own.
            let in_base = base.and_then(|b| Path::new(b).ancestors().map(|a| a.join(p)).find(|c| c.exists()));
            in_base.unwrap_or_else(|| cwd.join(p))
        };
        let abs = normalize(&abs);
        match &self.canonical {
            Some(c) => abs.strip_prefix(c).map(|r| self.root.join(r)).unwrap_or(abs),
            None => abs,
        }
    }
}

/// Removes `.` and resolvable `..` components without touching the file system.
pub(crate) fn normalize(p: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir if out.file_name().is_some() => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// Line texts of files, for converting printed columns to UTF-16.
#[derive(Default)]
pub(super) struct Lines {
    files: HashMap<PathBuf, Option<Vec<String>>>,
}

impl Lines {
    fn line(&mut self, path: &Path, line: u32) -> Option<&str> {
        let lines = self.files.entry(path.to_path_buf()).or_insert_with(|| {
            std::fs::read(path).ok().map(|b| String::from_utf8_lossy(&b).lines().map(str::to_owned).collect())
        });
        lines.as_ref()?.get(line as usize).map(String::as_str)
    }
}

/// 1-based column in `unit` → 0-based UTF-16 column of `text`.
pub(super) fn utf16_col(text: Option<&str>, col: u32, unit: ColUnit) -> u32 {
    let n = col.saturating_sub(1);
    let Some(text) = text else { return n };
    match unit {
        ColUnit::Utf16 => n,
        ColUnit::Char => {
            text.chars().take(n as usize).map(|c| c.len_utf16() as u32).sum::<u32>()
                + n.saturating_sub(text.chars().count() as u32)
        }
        ColUnit::Byte => {
            let mut b = n as usize;
            while b > 0 && b < text.len() && !text.is_char_boundary(b) {
                b -= 1;
            }
            let b = b.min(text.len());
            text[..b].encode_utf16().count() as u32 + (n as usize).saturating_sub(text.len()) as u32
        }
    }
}

/// UTF-16 length of the identifier starting at UTF-16 column `col` of `text`.
pub(super) fn identifier_len(text: &str, col: u32) -> u32 {
    let mut at = 0;
    let mut len = 0;
    for c in text.chars() {
        if at >= col {
            if !(c.is_alphanumeric() || c == '_' || c == '$') {
                break;
            }
            len += c.len_utf16() as u32;
        }
        at += c.len_utf16() as u32;
    }
    len
}

pub(super) fn resolve(raw: RawMessage, cwd: &Path, paths: &PathMap, lines: &mut Lines) -> BuildMessage {
    let path = raw.path.as_deref().map(|p| paths.resolve(p, cwd, raw.base.as_deref()));
    let range = match (&path, raw.line) {
        (Some(p), Some(line)) => {
            let l = line - 1;
            let start_col = raw.col.map_or(0, |c| utf16_col(lines.line(p, l), c, raw.unit));
            let end = match (raw.end_line, raw.end_col) {
                (Some(el), Some(ec)) if el >= line => {
                    let el = el - 1;
                    Pos::new(el, utf16_col(lines.line(p, el), ec, raw.unit))
                }
                // A point: underline the identifier there, like the compilers' carets.
                _ => {
                    let word = lines.line(p, l).map_or(0, |t| identifier_len(t, start_col));
                    Pos::new(l, start_col + word)
                }
            };
            Some(Range::new(Pos::new(l, start_col), end))
        }
        _ => None,
    };
    BuildMessage { severity: raw.severity, text: raw.text, path: path.map(Into::into), range, code: raw.code }
}

pub(super) fn progress_of(line: &str) -> Option<(String, Option<f32>)> {
    let line = line.trim();
    if let Some((name, i, total)) = crate::sync::maven_building(line) {
        return Some((format!("Building {name}"), Some((i.saturating_sub(1) as f32 / total.max(1) as f32).min(1.0))));
    }
    if let Some(task) = line.strip_prefix("> Task ") {
        return Some((format!("Running {}", task.split_whitespace().next().unwrap_or(task)), None));
    }
    if let Some(krate) = line.strip_prefix("Compiling ") {
        return Some((format!("Compiling {}", krate.split_whitespace().next().unwrap_or(krate)), None));
    }
    // SwiftPM: `[5/7] Compiling Tally Receipt.swift`.
    if let Some((step, task)) = line.strip_prefix('[').and_then(|l| l.split_once("] "))
        && let Some((i, total)) = step.split_once('/')
        && let (Ok(i), Ok(total)) = (i.parse::<u32>(), total.parse::<u32>())
    {
        return Some((task.to_owned(), Some((i as f32 / total.max(1) as f32).min(1.0))));
    }
    None
}

/// Messages of a build whose output arrives line by line (an Xcode or Gradle run configuration),
/// each reported once: xcodebuild prints a message for every architecture and again on retries.
pub struct OutputMessages {
    /// One for each stream: their lines arrive in any order. `xcodebuild`'s share the first.
    parsers: [OutputParser; 2],
    cwd: PathBuf,
    paths: PathMap,
    lines: Lines,
    seen: HashSet<(Option<PathBuf>, Option<Range>, String)>,
    /// The Android modules, for a Gradle build of them.
    android: Option<AndroidSources>,
    /// Gradle printed `BUILD SUCCESSFUL`; its other stream may still bring messages.
    succeeded: bool,
    /// The build is over; what follows is the app's console.
    done: bool,
}

impl OutputMessages {
    /// `xcodebuild` started in `cwd`.
    pub fn xcodebuild(root: &Path, cwd: &Path) -> Self {
        Self::new(root, cwd, Format::Xcode)
    }

    /// Gradle started in `cwd`, building the modules of `android`.
    pub fn android_gradle(root: &Path, cwd: &Path, android: AndroidSources) -> Self {
        OutputMessages { android: Some(android), ..Self::new(root, cwd, Format::AndroidGradle) }
    }

    /// Relative paths resolve against `cwd`; paths under `root`'s canonical form map back to `root`.
    fn new(root: &Path, cwd: &Path, format: Format) -> Self {
        OutputMessages {
            parsers: [OutputParser::new(format), OutputParser::new(format)],
            cwd: cwd.to_path_buf(),
            paths: PathMap::new(root),
            lines: Lines::default(),
            seen: HashSet::new(),
            android: None,
            succeeded: false,
            done: false,
        }
    }

    /// Messages completed by `line` (without its line break) of stdout or `stderr`.
    pub fn feed(&mut self, stderr: bool, line: &str) -> Vec<BuildMessage> {
        if self.done {
            return Vec::new();
        }
        let result = parse::strip_ansi(line);
        let result = result.trim();
        if self.android.is_some() {
            self.succeeded |= result.starts_with("BUILD SUCCESSFUL in ");
        } else if result.len() > 6 && result.starts_with("** ") && result.ends_with(" **") {
            self.done = true;
            return self.finish();
        }
        let raws = self.parsers[usize::from(stderr && self.android.is_some())].feed(line).messages;
        self.resolve(raws)
    }

    /// The run's next step begins: after a successful Gradle build, both of its streams have ended
    /// and the app is next. Before the result it means nothing (the command echoed as it starts).
    pub fn step(&mut self) -> Vec<BuildMessage> {
        if !self.succeeded || self.done {
            return Vec::new();
        }
        self.done = true;
        self.finish()
    }

    /// The messages still waiting for detail lines.
    pub fn finish(&mut self) -> Vec<BuildMessage> {
        let raws = self.parsers.iter_mut().flat_map(OutputParser::finish).collect();
        self.resolve(raws)
    }

    fn resolve(&mut self, raws: Vec<RawMessage>) -> Vec<BuildMessage> {
        raws.into_iter()
            .map(|mut raw| {
                if let Some(android) = &self.android {
                    android.place(&mut raw);
                }
                let mut m = resolve(raw, &self.cwd, &self.paths, &mut self.lines);
                // xcodebuild prints the folder it was started in, which may be a symlink to the project.
                if let Some(path) = m.path.clone().map(PathBuf::from)
                    && !path.starts_with(&self.paths.root)
                    && let Ok(real) = dunce::canonicalize(&path)
                    && let Some(real) = real.to_str()
                {
                    let mapped = self.paths.resolve(real, &self.cwd, None);
                    if mapped.starts_with(&self.paths.root) {
                        m.path = Some(mapped.into());
                    }
                }
                m
            })
            .filter(|m| {
                let text = self.android.as_ref().map_or_else(|| m.text.clone(), |a| a.without_variants(&m.text));
                self.seen.insert((m.path.clone().map(Into::into), m.range, text))
            })
            .collect()
    }
}

/// Per-file editor / Problems diagnostics of the messages that have a position.
pub fn diagnostics(messages: &[BuildMessage]) -> BTreeMap<PathBuf, Vec<Diagnostic>> {
    diagnostics_from(messages, DIAGNOSTICS_SOURCE)
}

/// [`diagnostics`] reported by `source`.
pub fn diagnostics_from(messages: &[BuildMessage], source: &str) -> BTreeMap<PathBuf, Vec<Diagnostic>> {
    let mut out: BTreeMap<PathBuf, Vec<Diagnostic>> = BTreeMap::new();
    for m in messages {
        let (Some(path), Some(range)) = (&m.path, m.range) else { continue };
        out.entry(path.to_path_buf()).or_default().push(Diagnostic {
            range,
            severity: m.severity,
            message: m.text.clone(),
            source: Some(source.to_owned()),
            code: m.code.clone(),
            unnecessary: false,
            deprecated: false,
            server: Some(source.to_owned()),
        });
    }
    out
}
