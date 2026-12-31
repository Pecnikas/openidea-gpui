//! What the editor offers in a unit: problems, hints, navigation and completion.

use super::super::{
    ConfFiles, Location, MAX_CONF_BYTES, Problem, Span, Suggestion, SuggestionKind, nearest, normalized,
};
use super::parse::{Section, Setting, UnitFile, parse};
use super::reference::{Key, Kind, Reference, TYPES};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Targets units are most often tied to.
const TARGETS: &[&str] = &[
    "basic.target",
    "default.target",
    "graphical.target",
    "local-fs.target",
    "multi-user.target",
    "network-online.target",
    "network.target",
    "remote-fs.target",
    "shutdown.target",
    "sockets.target",
    "sysinit.target",
    "timers.target",
];

const YES: &[&str] = &["1", "yes", "y", "true", "t", "on"];
const NO: &[&str] = &["0", "no", "n", "false", "f", "off"];

/// One unit file and the folder it lies in.
#[derive(Debug)]
pub struct Unit {
    pub path: PathBuf,
    pub text: Arc<str>,
    pub tree: UnitFile,
    /// `service`, `timer`…: of the unit a drop-in belongs to, too.
    pub kind: Option<&'static str>,
    reference: Arc<Reference>,
}

impl Unit {
    pub fn load(path: &Path, files: &dyn ConfFiles) -> Option<Self> {
        let path = normalized(path);
        let text = files.read(&path).filter(|t| t.len() <= MAX_CONF_BYTES)?;
        let tree = parse(&text);
        let kind = kind_of(&path);
        Some(Self { path, text, tree, kind, reference: Reference::get() })
    }

    /// The sections a file of this kind may have.
    fn sections(&self) -> Vec<&'static str> {
        let own = TYPES.iter().filter(|(kind, _)| self.kind.is_none_or(|k| k == *kind)).flat_map(|(_, s)| *s);
        ["Unit", "Install"].into_iter().chain(own.copied()).collect()
    }

    pub fn problems(&self) -> Vec<Problem> {
        let mut out = self.tree.problems.clone();
        let sections = self.sections();
        for section in &self.tree.sections {
            // Names with `X-` are for other programs.
            if section.name.starts_with("X-") {
                continue;
            }
            if !sections.contains(&section.name.as_str()) {
                let known = TYPES.iter().any(|(_, s)| s.contains(&section.name.as_str()));
                let message = match self.kind {
                    Some(kind) if known => {
                        format!("A .{kind} file has no section [{}]: systemd ignores it", section.name)
                    }
                    _ => match near(&section.name, sections.iter().copied()) {
                        Some(near) => format!("Unknown section [{}]; did you mean [{near}]?", section.name),
                        None => format!("Unknown section [{}]: systemd ignores it", section.name),
                    },
                };
                out.push(Problem::warning(section.name_span, "systemd-section", message));
                continue;
            }
            for setting in section.settings.iter().filter(|s| !s.key.starts_with("X-")) {
                out.extend(match self.reference.key(&section.name, &setting.key) {
                    Some(key) => value_problem(key, setting),
                    None => Some(self.unknown_key(section, setting, &sections)),
                });
            }
        }
        out.extend(self.many_commands());
        out.sort_by_key(|p| (p.span.start, p.span.end));
        out
    }

    fn unknown_key(&self, section: &Section, setting: &Setting, sections: &[&str]) -> Problem {
        let name = &setting.key;
        let elsewhere = self.reference.keys.iter().find(|k| k.name == name && sections.iter().any(|s| k.is_in(s)));
        let here = self.reference.keys.iter().filter(|k| k.is_in(&section.name) && k.kind != Kind::Obsolete);
        let message = if let Some(key) = elsewhere {
            let place = key.sections().find(|s| sections.contains(s)).unwrap_or_default();
            format!("`{name}` belongs in [{place}], not in [{}]: systemd ignores it here", section.name)
        } else if let Some(near) = near(name, here.map(|k| k.name)) {
            format!("Unknown key `{name}` in [{}]; did you mean `{near}`?", section.name)
        } else {
            format!("Unknown key `{name}` in [{}]: systemd ignores it", section.name)
        };
        Problem::warning(setting.key_span, "systemd-key", message)
    }

    /// Several `ExecStart` in a service that is not `Type=oneshot`: it is refused.
    fn many_commands(&self) -> Option<Problem> {
        // A drop-in does not know the type its unit has.
        if self.path.extension().is_none_or(|e| e != "service") {
            return None;
        }
        let service: Vec<&Section> = self.tree.sections.iter().filter(|s| s.name == "Service").collect();
        let kind = service.iter().flat_map(|s| s.all("Type")).next_back().map(|s| s.value.as_str());
        if kind == Some("oneshot") {
            return None;
        }
        let mut commands: Vec<&Setting> = Vec::new();
        for setting in service.iter().flat_map(|s| s.all("ExecStart")) {
            // An empty value takes back those before.
            if setting.value.is_empty() {
                commands.clear();
            } else {
                commands.push(setting);
            }
        }
        let second = commands.get(1)?;
        let message = "Only a service with `Type=oneshot` may have more than one `ExecStart`";
        Some(Problem::error(second.key_span, "systemd-exec-start", message))
    }

    fn setting_at(&self, offset: usize) -> Option<(&Section, &Setting)> {
        self.tree.sections.iter().find_map(|section| {
            let on = |s: &&Setting| s.key_span.touches(offset) || s.value_span.touches(offset);
            section.settings.iter().find(on).map(|s| (section, s))
        })
    }

    /// The name of the unit at `offset` in a value that lists units.
    fn unit_at(&self, offset: usize) -> Option<(Span, &str)> {
        let (section, setting) = self.setting_at(offset)?;
        if self.reference.key(&section.name, &setting.key)?.kind != Kind::Unit || setting.key_span.touches(offset) {
            return None;
        }
        let word = |c: char| !c.is_whitespace();
        let value = setting.value_span;
        let before = &self.text[value.start..offset];
        let start = offset - before.len() + before.rfind(|c| !word(c)).map_or(0, |i| i + 1);
        let after = &self.text[offset..value.end.max(offset)];
        let span = Span::new(start, offset + after.find(|c| !word(c)).unwrap_or(after.len()));
        Some((span, span.of(&self.text))).filter(|(_, name)| !name.is_empty())
    }

    /// The file of the unit `name` next to this one: of its template when it is an instance.
    fn file_of(&self, name: &str, files: &dyn ConfFiles) -> Option<PathBuf> {
        let mut dir = self.path.parent()?;
        if dir.extension().is_some_and(|e| e == "d") {
            dir = dir.parent()?;
        }
        let names = files.list(dir);
        let template = name.split_once('@').and_then(|(stem, rest)| {
            let (_, kind) = rest.rsplit_once('.')?;
            Some(format!("{stem}@.{kind}"))
        });
        let found = [Some(name.to_owned()), template].into_iter().flatten().find(|n| names.contains(n))?;
        Some(dir.join(found))
    }

    pub fn targets(&self, offset: usize, files: &dyn ConfFiles) -> Vec<Location> {
        let file = self.unit_at(offset).and_then(|(_, name)| self.file_of(name, files));
        file.into_iter().map(|path| Location { path, span: Span::default() }).collect()
    }

    /// Markdown for the key, section or unit at `offset`, and its range.
    pub fn hover(&self, offset: usize, files: &dyn ConfFiles) -> Option<(Span, String)> {
        if let Some((span, name)) = self.unit_at(offset) {
            let tree = parse(&files.read(&self.file_of(name, files)?)?);
            let description = tree.sections.iter().flat_map(|s| s.all("Description")).next_back()?;
            return Some((span, format!("**{name}**\n\n{}", description.value)));
        }
        let (section, setting) = self.setting_at(offset).filter(|(_, s)| s.key_span.touches(offset))?;
        Some((setting.key_span, documentation(self.reference.key(&section.name, &setting.key)?)))
    }

    /// What can stand at `offset`: sections, keys of the section, and values.
    pub fn suggestions(&self, offset: usize, files: &dyn ConfFiles) -> Vec<Suggestion> {
        let text = &self.text;
        if self.tree.comments.iter().any(|c| c.start < offset && offset <= c.end) {
            return Vec::new();
        }
        let line = text[..offset].rfind('\n').map_or(0, |i| i + 1);
        let typed = text[line..offset].trim_start();
        let from = offset - typed.len();
        let rest = &text[offset..];
        let word_end = |is: fn(char) -> bool| offset + rest.find(|c| !is(c)).unwrap_or(rest.len());
        if let Some(name) = typed.strip_prefix('[') {
            let end = word_end(|c| c.is_alphanumeric() || c == '-');
            let replace = Span::new(offset - name.len(), end);
            let close = if text[end..].starts_with(']') { "" } else { "]" };
            let section = |s: &'static str| Suggestion {
                insert: format!("{s}{close}"),
                ..suggestion(s.to_owned(), replace, SuggestionKind::Section, None)
            };
            return self.sections().into_iter().map(section).collect();
        }
        let Some(section) = self.tree.sections.iter().rev().find(|s| s.name_span.end < offset) else {
            return Vec::new();
        };
        let setting = section.settings.iter().rev().find(|s| s.key_span.end < offset);
        let continued = setting
            .filter(|s| s.value_span.start <= offset && (s.value_span.end >= offset || line <= s.value_span.start));
        if let Some(setting) = continued {
            let Some(key) = self.reference.key(&section.name, &setting.key) else { return Vec::new() };
            return self.values(key, setting, offset, files);
        }
        if typed.contains('=') {
            return Vec::new();
        }
        let end = word_end(|c| c.is_alphanumeric());
        let equals = if text[end..].trim_start_matches([' ', '\t']).starts_with('=') { "" } else { "=" };
        let known = self.reference.keys.iter().filter(|k| k.is_in(&section.name) && k.kind != Kind::Obsolete);
        known
            .map(|k| Suggestion {
                insert: format!("{}{equals}", k.name),
                documentation: Some(documentation(k)),
                ..suggestion(k.name.to_owned(), Span::new(from, end), SuggestionKind::Key, None)
            })
            .collect()
    }

    fn values(&self, key: &Key, setting: &Setting, offset: usize, files: &dyn ConfFiles) -> Vec<Suggestion> {
        let whole = Span::new(setting.value_span.start, setting.value_span.end.max(offset));
        let words: Vec<String> = match key.kind {
            Kind::Bool | Kind::Flag => vec!["yes".to_owned(), "no".to_owned()],
            Kind::Choice(words) => words.split(',').map(str::to_owned).collect(),
            Kind::Unit => {
                let before = &self.text[whole.start..offset];
                let start = whole.start + before.rfind(char::is_whitespace).map_or(0, |i| i + 1);
                let after = &self.text[offset..whole.end];
                let end = offset + after.find(char::is_whitespace).unwrap_or(after.len());
                let is_unit = |n: &String| TYPES.iter().any(|(kind, _)| n.ends_with(&format!(".{kind}")));
                let dir = self.path.parent().unwrap_or(Path::new(""));
                let mut names: Vec<String> = files.list(dir).into_iter().filter(is_unit).collect();
                names.sort();
                names.retain(|n| dir.join(n) != self.path);
                names.extend(
                    TARGETS
                        .iter()
                        .filter(|t| !names.contains(&(**t).to_owned()))
                        .map(|t| (*t).to_owned())
                        .collect::<Vec<_>>(),
                );
                let replace = Span::new(start, end);
                return names.into_iter().map(|n| suggestion(n, replace, SuggestionKind::Value, None)).collect();
            }
            _ => Vec::new(),
        };
        words.into_iter().map(|w| suggestion(w, whole, SuggestionKind::Value, None)).collect()
    }
}

/// `service` of `a.service`, `a@.service` and of `a.service.d/b.conf`.
fn kind_of(path: &Path) -> Option<&'static str> {
    let of = |name: &str| TYPES.iter().map(|(kind, _)| *kind).find(|k| name.rsplit('.').next() == Some(k));
    let name = |p: &Path| p.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_owned();
    let folder = path.parent().map(name).unwrap_or_default();
    // `service.d` is for all services.
    of(&name(path)).or_else(|| of(folder.strip_suffix(".d")?))
}

fn value_problem(key: &Key, setting: &Setting) -> Option<Problem> {
    let value = setting.value.as_str();
    // An empty value resets the key; a specifier is known only when the unit is loaded.
    if value.is_empty() || value.contains('%') {
        return None;
    }
    let message = match key.kind {
        Kind::Bool => {
            let lower = value.to_ascii_lowercase();
            if YES.contains(&lower.as_str()) || NO.contains(&lower.as_str()) {
                return None;
            }
            format!("`{}` takes yes or no", key.name)
        }
        Kind::Choice(words) => {
            // Some of these take a yes or no in any spelling, and a few a word with an argument.
            let known = words.split(',').any(|w| w == value) || value.contains(':');
            let boolean = words.split(',').any(|w| w == "yes") && (YES.contains(&value) || NO.contains(&value));
            let number = value.bytes().all(|b| b.is_ascii_digit());
            if known || boolean || number {
                return None;
            }
            match near(value, words.split(',')) {
                Some(near) => format!("Unknown value `{value}` of `{}`; did you mean `{near}`?", key.name),
                None => format!("Unknown value `{value}` of `{}`; it takes {}", key.name, words.replace(',', ", ")),
            }
        }
        _ => return None,
    };
    Some(Problem::warning(setting.value_span, "systemd-value", message))
}

/// A word that differs in its case only, or by a typo.
fn near<'a>(word: &str, known: impl Iterator<Item = &'a str> + Clone) -> Option<&'a str> {
    known.clone().find(|k| k.eq_ignore_ascii_case(word)).or_else(|| nearest(word, known))
}

fn suggestion(label: String, replace: Span, kind: SuggestionKind, detail: Option<String>) -> Suggestion {
    Suggestion { insert: label.clone(), label, replace, kind, detail, documentation: None }
}

/// Markdown about a key.
fn documentation(key: &Key) -> String {
    let values = match key.kind {
        Kind::Bool => "\n\nValues: `yes`, `no`".to_owned(),
        Kind::Choice(words) => format!("\n\nValues: `{}`", words.replace(',', "`, `")),
        Kind::Time => "\n\nA time: `30s`, `5min`, `1h 30min`; a number alone is seconds".to_owned(),
        _ => String::new(),
    };
    format!("**{}**\n\n{}{values}\n\n[systemd manual]({})", key.name, key.description, key.link())
}
