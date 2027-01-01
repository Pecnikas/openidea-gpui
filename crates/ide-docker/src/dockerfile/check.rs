//! Problems of a Dockerfile, by BuildKit's own rules: what fails the build is an error, what builds into something else
//! than written is a warning.

use super::context::{self, Project};
use super::expand;
use super::model::{Base, Model, Reader, StageUse, StageUseKind, VarKind, VarUse, is_predefined, mount_fields};
use super::parse::{Document, Flag, Form, Instruction, Kind, Pair, Span, Word};
use super::spec::{self, FlagType, closest};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    /// Worth a look, and may be fine.
    Weak,
    Warning,
    /// The build fails.
    Error,
}

/// A replacement that fixes a problem.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fix {
    pub title: String,
    pub at: Span,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    /// Bytes of the source.
    pub at: Span,
    pub severity: Severity,
    pub code: &'static str,
    pub message: String,
    pub fix: Option<Fix>,
    /// The place that causes it, in another file: its path from the project root, and the range.
    pub cause: Option<(String, Span)>,
}

impl Problem {
    fn with_fix(&mut self, fix: Option<Fix>) {
        self.fix = fix;
    }
}

pub(super) struct Checker<'a> {
    pub doc: &'a Document,
    pub model: &'a Model,
    pub found: Vec<Problem>,
    /// The instruction being checked.
    index: usize,
    /// Answers of [`sets`] by instruction and name.
    set: HashMap<(usize, String), bool>,
}

/// The problems of `doc`, in file order. Paths are checked when there is a `project` to look in.
pub fn check(doc: &Document, model: &Model, project: Option<&Project>) -> Vec<Problem> {
    let mut checker = Checker { doc, model, found: Vec::new(), index: 0, set: HashMap::new() };
    checker.directives();
    checker.structure();
    for (i, ins) in doc.instructions.iter().enumerate() {
        checker.index = i;
        checker.instruction(ins, i);
    }
    checker.stage_uses();
    checker.variables();
    if let Some(project) = project {
        context::check(&mut checker, project);
    }
    let mut found = checker.found;
    found.sort_by_key(|p| (p.at.start, std::cmp::Reverse(p.severity)));
    found.dedup();
    found
}

/// Images people copy from without a tag, which are not a misspelt stage.
const KNOWN_IMAGES: [&str; 24] = [
    "alpine",
    "busybox",
    "caddy",
    "centos",
    "composer",
    "debian",
    "docker",
    "fedora",
    "golang",
    "gradle",
    "httpd",
    "maven",
    "memcached",
    "mysql",
    "nginx",
    "node",
    "openjdk",
    "php",
    "postgres",
    "python",
    "redis",
    "ruby",
    "rust",
    "ubuntu",
];

impl Checker<'_> {
    pub fn add(
        &mut self,
        at: Span,
        severity: Severity,
        code: &'static str,
        message: impl Into<String>,
    ) -> &mut Problem {
        self.found.push(Problem { at, severity, code, message: message.into(), fix: None, cause: None });
        self.found.last_mut().expect("just pushed")
    }

    fn error(&mut self, at: Span, code: &'static str, message: impl Into<String>) -> &mut Problem {
        self.add(at, Severity::Error, code, message)
    }

    fn directives(&mut self) {
        let doc = self.doc;
        for (i, d) in doc.directives.iter().enumerate() {
            let at = d.name_at.start..d.value_at.end;
            if doc.directives[..i].iter().any(|o| o.name == d.name) {
                self.error(at, "duplicate-directive", format!("`{}` can be set only once", d.name));
            } else if d.name == "escape" && !matches!(d.value.as_str(), "\\" | "`") {
                self.error(d.value_at.clone(), "escape-directive", "The escape character can only be `\\` or `` ` ``");
            }
        }
        for (name, at) in &doc.late_directives {
            self.add(
                at.clone(),
                Severity::Weak,
                "late-directive",
                format!(
                    "`{name}` only works at the top of the file, before other comments, blank lines and instructions"
                ),
            );
        }
    }

    fn structure(&mut self) {
        let (doc, model) = (self.doc, self.model);
        let known = |i: &&Instruction| i.kind.is_some();
        if model.stages.is_empty() {
            if let Some(ins) = doc.instructions.iter().filter(known).find(|i| !i.is(Kind::Arg)) {
                self.error(ins.at(&ins.name), "no-from", "`FROM` must come first: there is no stage to add this to");
            } else if let Some(last) = doc.instructions.iter().rfind(known) {
                self.error(last.at(&last.name), "no-from", "A Dockerfile needs a `FROM`");
            }
        } else {
            let first = model.stages[0].instructions.start;
            if let Some(ins) = doc.instructions[..first].iter().filter(known).find(|i| !i.is(Kind::Arg)) {
                self.error(ins.at(&ins.name), "no-from", "Only `ARG` can come before the first `FROM`");
            }
        }
        for (i, stage) in model.stages.iter().enumerate() {
            let (Some(name), Some(at)) = (&stage.name, &stage.name_at) else { continue };
            if model.find_stage(name, Some(i)).is_some() {
                self.add(
                    at.clone(),
                    Severity::Warning,
                    "duplicate-stage",
                    format!("There is already a stage called `{name}`; the name now means this one"),
                );
            }
            if matches!(name.as_str(), "scratch" | "context") {
                self.add(at.clone(), Severity::Warning, "reserved-stage", format!("`{name}` is a reserved name"));
            }
        }
        for stage in &model.stages {
            for kind in [Kind::Cmd, Kind::Entrypoint, Kind::Healthcheck] {
                let same: Vec<_> = doc.instructions[stage.instructions.clone()].iter().filter(|i| i.is(kind)).collect();
                for ins in same.iter().rev().skip(1) {
                    let message = format!("Only the last `{}` of a stage counts; this one is ignored", kind.name());
                    self.add(ins.at(&ins.name), Severity::Warning, "repeated-instruction", message);
                }
            }
        }
        self.casing();
        self.workdirs();
    }

    /// Keywords all in capitals or all in lower case: the ones unlike the rest are reported.
    fn casing(&mut self) {
        let doc = self.doc;
        let known = || doc.instructions.iter().filter(|i| i.kind.is_some());
        let lower = known().filter(|i| is_lower(i.word(&i.name))).count();
        let upper = known().filter(|i| is_upper(i.word(&i.name))).count();
        for ins in known() {
            let name = ins.word(&ins.name);
            let (fine, want) = if lower > upper {
                (is_lower(name), name.to_lowercase())
            } else {
                (is_upper(name), name.to_uppercase())
            };
            if !fine {
                let at = ins.at(&ins.name);
                let message = format!("Write `{want}` like the other instructions");
                self.add(at.clone(), Severity::Weak, "casing", message).with_fix(Some(Fix {
                    title: format!("Change to `{want}`"),
                    at,
                    text: want,
                }));
            }
        }
    }

    fn workdirs(&mut self) {
        let (doc, model) = (self.doc, self.model);
        let first = |stage: usize| {
            let range = model.stages[stage].instructions.clone();
            range.map(|i| (i, &doc.instructions[i])).find(|(_, i)| i.is(Kind::Workdir) && !i.words.is_empty())
        };
        for stage in 0..model.stages.len() {
            let Some((i, ins)) = first(stage) else { continue };
            if model.chain(stage).skip(1).any(|s| first(s).is_some()) {
                continue;
            }
            let word = &ins.words[0];
            let Some((path, _)) = model.resolve(doc, &word.text, i) else { continue };
            let drive = path.as_bytes().get(1) == Some(&b':');
            if !path.is_empty() && !path.starts_with(['/', '\\']) && !drive {
                let message = "The path is relative to the base image's working folder; write it from `/`";
                self.add(ins.at(&word.at), Severity::Warning, "relative-workdir", message);
            }
        }
    }

    fn instruction(&mut self, ins: &Instruction, i: usize) {
        let name_at = ins.at(&ins.name);
        for blank in &ins.blanks {
            let message = "Blank line inside an instruction. Remove it, or end the line above without a continuation";
            self.add(blank.clone(), Severity::Warning, "blank-continuation", message);
        }
        let Some(kind) = ins.kind else {
            let word = ins.word(&ins.name).to_owned();
            let near = closest(&word, Kind::ALL.map(Kind::name));
            let message = did_you_mean(format!("Unknown instruction `{word}`"), near);
            self.error(name_at.clone(), "unknown-instruction", message).with_fix(near.map(|n| replace(name_at, n)));
            return;
        };
        self.flags(ins, kind);
        if ins.form == Form::JsonNotStrings {
            self.error(ins.at(&ins.rest), "json-strings", "The array can hold only strings");
            return;
        }
        for heredoc in ins.heredocs.iter().filter(|h| !h.closed) {
            let message = format!("The heredoc is not closed: there is no line with only `{}`", heredoc.name);
            self.error(ins.at(&heredoc.at), "unclosed-heredoc", message);
        }
        if ins.form == Form::Plain && matches!(kind, Kind::Run | Kind::Cmd | Kind::Entrypoint | Kind::Volume) {
            self.broken_json(ins);
        }
        let empty = ins.words.is_empty();
        match kind {
            Kind::From => self.from(ins, i),
            Kind::Copy | Kind::Add => self.copy(ins, kind),
            Kind::Arg | Kind::Env | Kind::Label => self.pairs(ins, kind),
            Kind::Expose if !empty => {
                for word in &ins.words {
                    self.port(ins, word, i);
                }
            }
            Kind::Expose => self.missing(ins, "`EXPOSE` needs a port"),
            Kind::Volume if empty => self.missing(ins, "`VOLUME` needs a path"),
            Kind::Volume => {
                if let Some(word) = ins.words.iter().find(|w| w.text.trim().is_empty()) {
                    self.error(ins.at(&word.at), "missing-argument", "The path is empty");
                }
            }
            Kind::Workdir if empty => self.missing(ins, "`WORKDIR` needs a path"),
            Kind::User if empty => self.missing(ins, "`USER` needs a user"),
            Kind::User if ins.words[0].text.contains(char::is_whitespace) => {
                let message = "The name has a space: the container will not find such a user";
                self.add(ins.at(&ins.words[0].at), Severity::Warning, "user-name", message);
            }
            Kind::Maintainer => {
                if empty {
                    self.missing(ins, "`MAINTAINER` needs a name");
                }
                let message = "`MAINTAINER` is deprecated; use `LABEL org.opencontainers.image.authors=…`";
                self.add(name_at, Severity::Weak, "deprecated-maintainer", message);
            }
            Kind::Stopsignal if empty => self.missing(ins, "`STOPSIGNAL` needs a signal"),
            Kind::Stopsignal => {
                let word = &ins.words[0];
                if let Some((signal, _)) =
                    self.model.resolve(self.doc, &word.text, i).filter(|(s, _)| !spec::is_signal(s))
                {
                    self.error(ins.at(&word.at), "signal", format!("Unknown signal `{signal}`"));
                }
            }
            Kind::Shell if ins.form != Form::Json => {
                let message = "`SHELL` takes a JSON array: `SHELL [\"/bin/bash\", \"-c\"]`";
                self.error(ins.at(&or_name(ins)), "shell-json", message);
            }
            Kind::Shell if empty => self.missing(ins, "`SHELL` needs a program"),
            Kind::Healthcheck => self.healthcheck(ins),
            Kind::Onbuild => match ins.trigger.as_deref() {
                None => self.missing(ins, "`ONBUILD` needs an instruction"),
                Some(Instruction { kind: Some(k @ (Kind::Onbuild | Kind::From | Kind::Maintainer)), name, .. }) => {
                    self.error(ins.at(name), "onbuild-trigger", format!("`{}` cannot be used in `ONBUILD`", k.name()));
                }
                Some(trigger) => self.instruction(trigger, i),
            },
            Kind::Run | Kind::Cmd | Kind::Entrypoint | Kind::Workdir | Kind::User | Kind::Shell => {
                if empty && kind == Kind::Run {
                    self.add(name_at, Severity::Warning, "missing-argument", "`RUN` has no command");
                }
            }
        }
    }

    fn missing(&mut self, ins: &Instruction, message: &str) {
        self.error(ins.at(&ins.name), "missing-argument", message);
    }

    fn flags(&mut self, ins: &Instruction, kind: Kind) {
        let specs = spec::flags(kind);
        if kind == Kind::Healthcheck && ins.words.first().is_some_and(|w| w.text.eq_ignore_ascii_case("none")) {
            return;
        }
        for (n, flag) in ins.flags.iter().enumerate() {
            let at = ins.at(&flag.name_at);
            let Some(known) = specs.iter().find(|s| s.name == flag.name) else {
                let near = closest(&flag.name, specs.iter().map(|s| s.name));
                let message = did_you_mean(
                    format!("`{}` has no flag `--{}`", kind.name(), flag.name),
                    near.map(|n| format!("--{n}")).as_deref(),
                );
                self.error(at.clone(), "unknown-flag", message).with_fix(near.map(|n| replace(at, &format!("--{n}"))));
                continue;
            };
            if known.kind != FlagType::List && ins.flags[..n].iter().any(|f| f.name == flag.name) {
                self.error(at, "duplicate-flag", format!("`--{}` is set twice", flag.name));
                continue;
            }
            let value = flag.value.as_deref();
            match (known.kind, value) {
                (FlagType::Bool, None) => {}
                (FlagType::Bool, Some(v)) if matches!(v.to_lowercase().as_str(), "true" | "false") => {}
                (FlagType::Bool, Some(v)) if !v.is_empty() => {
                    self.error(
                        self.value_at(ins, flag),
                        "flag-value",
                        format!("`--{}` is `true` or `false`", flag.name),
                    );
                }
                (FlagType::Text, Some("")) if kind != Kind::From => {
                    let message = format!("`--{}` is empty, as if it was not there", flag.name);
                    self.add(at, Severity::Weak, "flag-value", message);
                }
                (_, None | Some("")) => {
                    self.error(at, "flag-value", format!("`--{}` needs a value", flag.name));
                }
                (_, Some(value)) => self.flag_value(ins, kind, flag, value),
            }
        }
    }

    fn value_at(&self, ins: &Instruction, flag: &Flag) -> Span {
        ins.at(flag.value_at.as_ref().unwrap_or(&flag.name_at))
    }

    fn flag_value(&mut self, ins: &Instruction, kind: Kind, flag: &Flag, value: &str) {
        let at = self.value_at(ins, flag);
        if kind == Kind::Healthcheck {
            if flag.name == "retries" {
                if value.parse::<i32>().ok().is_none_or(|n| n < 0) {
                    self.error(at, "flag-value", "`--retries` is a whole number, 0 or more");
                }
            } else {
                match duration_nanos(value) {
                    None => {
                        self.error(at, "duration", "A duration is a number with a unit: `30s`, `1m30s`, `500ms`");
                    }
                    Some(n) if n != 0.0 && n < 1e6 => {
                        self.error(at, "duration", "The shortest duration is `1ms`");
                    }
                    Some(_) => {}
                }
            }
            return;
        }
        if flag.name == "mount" {
            return self.mount(ins, flag);
        }
        if value.contains('$') {
            return;
        }
        let choice = |options: &'static [&'static str]| (!options.contains(&value)).then_some(options);
        let options = match flag.name.as_str() {
            "network" => choice(&spec::NETWORKS),
            "security" => choice(&spec::SECURITY),
            _ => None,
        };
        if let Some(options) = options {
            let near = closest(value, options.iter().copied());
            let message = format!("`--{}` is one of {}", flag.name, listed(options));
            self.error(at.clone(), "flag-value", message).with_fix(near.map(|n| replace(at, n)));
            return;
        }
        match flag.name.as_str() {
            "chmod" if !is_mode(value) => {
                self.error(at, "flag-value", "Permissions are octal (`755`) or symbolic (`u=rwX,go=rX`)");
            }
            "chown" if ins.flag("link").is_some_and(|l| l.value.as_deref() != Some("false")) => {
                if value.split(':').any(|p| !p.is_empty() && !p.bytes().all(|c| c.is_ascii_digit())) {
                    self.error(at, "chown-link", "With `--link`, `--chown` takes only numbers: `1000:1000`");
                }
            }
            "checksum" => {
                let sources = &ins.words[..ins.words.len().saturating_sub(1)];
                if sources.len() > 1 {
                    self.error(at, "checksum", "`--checksum` works with a single source");
                } else if sources.first().is_some_and(|s| !s.text.contains('$') && !context::is_remote(&s.text)) {
                    self.error(at, "checksum", "`--checksum` works only with a URL or a Git repository");
                }
            }
            _ => {}
        }
    }

    fn mount(&mut self, ins: &Instruction, flag: &Flag) {
        let fields = mount_fields(ins, flag);
        if fields.iter().any(|(f, _)| f.contains(['"', '\''])) {
            return;
        }
        let value = |keys: &[&str]| {
            let found = fields.iter().rev().filter_map(|(f, _)| f.split_once('='));
            found.filter(|(k, _)| keys.contains(&k.to_lowercase().as_str())).map(|(_, v)| v).next()
        };
        let kind = value(&["type"]).unwrap_or("bind").to_lowercase();
        let types = spec::MOUNT_TYPES.map(|(n, _)| n);
        for (field, at) in &fields {
            let (key, text) = field.split_once('=').map_or((*field, None), |(k, v)| (k, Some(v)));
            let key_at = ins.at(&(at.start..at.start + key.len()));
            let text_at = ins.at(&(at.start + (key.len() + 1).min(field.len())..at.end));
            let lower = key.to_lowercase();
            let Some((_, only, _)) = spec::MOUNT_KEYS.iter().find(|(k, ..)| *k == lower) else {
                let near = closest(key, spec::MOUNT_KEYS.iter().map(|(k, ..)| *k));
                let message = did_you_mean(format!("`--mount` has no option `{key}`"), near);
                self.error(key_at.clone(), "mount-option", message).with_fix(near.map(|n| replace(key_at, n)));
                continue;
            };
            let Some(text) = text else {
                if !matches!(lower.as_str(), "ro" | "readonly" | "rw" | "readwrite" | "required") {
                    self.error(key_at, "mount-option", format!("`{key}` needs a value: `{key}=…`"));
                }
                continue;
            };
            if text.contains('$') {
                if lower == "from" {
                    let message = "`from` cannot use variables. Add a stage: `FROM image:$VERSION AS name`";
                    self.error(text_at, "from-variable", message);
                }
                continue;
            }
            let one_of = |options: &[&str]| !options.contains(&text.to_lowercase().as_str());
            let wrong = match lower.as_str() {
                "type" => one_of(&types).then(|| format!("A mount type is one of {}", listed(&types))),
                "sharing" => one_of(&spec::SHARING).then(|| format!("`sharing` is one of {}", listed(&spec::SHARING))),
                "mode" => u32::from_str_radix(text, 8).is_err().then(|| "`mode` is an octal number: `0400`".to_owned()),
                "uid" | "gid" => text.parse::<u32>().is_err().then(|| format!("`{lower}` is a number")),
                _ => None,
            };
            if let Some(message) = wrong {
                self.error(text_at, "mount-option", message);
            } else if types.contains(&kind.as_str()) && !only.is_empty() && !only.contains(&kind.as_str()) {
                let severity = match lower.as_str() {
                    "size" | "required" | "sharing" | "mode" | "uid" | "gid" => Severity::Error,
                    "from" if kind == "secret" => Severity::Error,
                    _ => Severity::Weak,
                };
                self.add(key_at, severity, "mount-option", format!("`{key}` does not apply to a `{kind}` mount"));
            }
        }
        if fields.iter().any(|(f, _)| !is_mount_key(f.split('=').next().unwrap_or(f))) {
            return;
        }
        let whole = self.value_at(ins, flag);
        let target = value(&["target", "dst", "destination"]);
        if kind == "secret" && target.is_none() && value(&["id"]).is_none() && value(&["source", "src"]).is_none() {
            self.error(whole, "mount-option", "A `secret` mount needs an `id`");
        } else if matches!(kind.as_str(), "bind" | "cache" | "tmpfs")
            && target.is_none_or(str::is_empty)
            && !self.has_workdir()
        {
            // It goes over the working folder, which cannot be `/`.
            self.add(whole, Severity::Warning, "mount-option", format!("A `{kind}` mount needs a `target`"));
        }
    }

    /// Whether a `WORKDIR` counts at the instruction being checked.
    fn has_workdir(&self) -> bool {
        let Some(stage) = self.model.stage_at(self.index) else { return false };
        self.model.chain(stage).any(|s| {
            let range = self.model.stages[s].instructions.clone();
            range.filter(|i| *i < self.index).any(|i| self.doc.instructions[i].is(Kind::Workdir))
        })
    }

    /// `['a']`, `["a" "b"]`, `["a",]`: meant as JSON, run as a shell command.
    fn broken_json(&mut self, ins: &Instruction) {
        let text = ins.word(&ins.rest);
        let Some(inner) = text.strip_prefix('[').map(str::trim_start) else { return };
        let Some(quote) = inner.chars().next().filter(|c| matches!(c, '"' | '\'')) else { return };
        let Some(len) = inner[1..].find(quote) else { return };
        let after = inner[len + 2..].trim_start();
        let meant = match after.chars().next() {
            None | Some(',') => true,
            Some(']') => after.len() == 1,
            Some('"' | '\'') => after.ends_with(']'),
            _ => false,
        };
        if !meant {
            return;
        }
        let message = if quote == '\'' {
            "JSON strings take double quotes. As written, this runs as a shell command"
        } else {
            "Not a valid JSON array, so this runs as a shell command"
        };
        let at = ins.at(&ins.rest);
        let fixed = text.replace('\'', "\"");
        let valid = serde_json::from_str::<Vec<String>>(&fixed).is_ok() && !text.contains('\\');
        self.add(at.clone(), Severity::Warning, "json-form", message).with_fix(valid.then(|| Fix {
            title: "Use double quotes".into(),
            at,
            text: fixed,
        }));
    }

    fn from(&mut self, ins: &Instruction, i: usize) {
        let words = &ins.words;
        let (doc, model) = (self.doc, self.model);
        let Some(base) = words.first() else {
            return self.missing(ins, "`FROM` needs an image");
        };
        match words.len() {
            1 => {}
            3 if words[1].text.eq_ignore_ascii_case("as") => {
                let name = words[2].text.to_lowercase();
                let valid = name.starts_with(|c: char| c.is_ascii_lowercase())
                    && name.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"-_.".contains(&c));
                if !valid {
                    let message = "A stage name starts with a letter and has only letters, digits, `-`, `_` and `.`";
                    self.error(ins.at(&words[2].at), "stage-name", message);
                }
            }
            2 if words[1].text.eq_ignore_ascii_case("as") => {
                self.error(ins.at(&words[1].at), "from-arguments", "The stage name is missing after `AS`");
            }
            _ => {
                let at = words[1].at.start..words[words.len() - 1].at.end;
                self.error(ins.at(&at), "from-arguments", "After the image `FROM` takes only `AS name`");
            }
        }
        let at = ins.at(&base.at);
        if base.text.contains('$') {
            let known = |name: &str| {
                let value = model.find(doc, name, i, None).and_then(|d| model.value(doc, d, 0));
                value.or_else(|| spec::platform_arg(name).map(|_| "x".into()))
            };
            let Ok(expanded) = expand::expand(&base.text, doc.escape, &known) else { return };
            let invalid = reference_error(&expanded.text);
            let broken = expanded.text.is_empty() || invalid.is_some();
            let before = self.found.len();
            let undeclared = |u: &expand::Use| {
                model.find(doc, &u.name, i, None).is_none() && !is_predefined(&u.name, true) && !u.handles_missing
            };
            for used in &expanded.uses {
                let at = ins.at(&(base.at.start + used.at.start..base.at.start + used.at.end));
                if undeclared(used) {
                    let declared = model.decls.iter().filter(|d| d.stage.is_none() && d.instruction < i);
                    let near = closest(&used.name, declared.map(|d| d.name.as_str()));
                    let message =
                        did_you_mean(format!("There is no `ARG {}` before the first `FROM`", used.name), near);
                    let severity = if broken { Severity::Error } else { Severity::Warning };
                    self.add(at.clone(), severity, "undeclared-arg", message).with_fix(near.map(|n| replace(at, n)));
                } else if broken && known(&used.name).is_none_or(|v| v.is_empty()) && !used.handles_missing {
                    let message = format!(
                        "`{0}` has no default value, so the build fails without `--build-arg {0}=…`",
                        used.name
                    );
                    self.add(at, Severity::Weak, "no-default", message);
                }
            }
            if let Some(message) = invalid.filter(|_| expanded.exact && self.found.len() == before) {
                self.error(at, "image-name", message);
            }
            return;
        }
        let Some(stage) = model.stage_at(i).filter(|s| model.stages[*s].base == Base::Image) else { return };
        if let Some(message) = reference_error(&base.text) {
            self.error(at, "image-name", message);
            return;
        }
        if base.text.contains(['/', ':', '@', '.']) {
            return;
        }
        if model.find_stage(&base.text, None).is_some() {
            let message = format!("Stage `{0}` is declared later, so this is the image `{0}`", base.text);
            self.add(at, Severity::Warning, "later-stage", message);
        } else if !KNOWN_IMAGES.contains(&base.text.as_str()) {
            let names = model.stages[..stage].iter().filter_map(|s| s.name.as_deref());
            if let Some(near) = closest(&base.text, names) {
                let message =
                    did_you_mean(format!("There is no stage `{0}`, so this is the image `{0}`", base.text), Some(near));
                self.add(at.clone(), Severity::Warning, "unknown-stage", message).with_fix(Some(replace(at, near)));
            }
        }
    }

    fn copy(&mut self, ins: &Instruction, kind: Kind) {
        let name = kind.name();
        if ins.words.len() < 2 {
            let message = if ins.words.is_empty() { "a source and a destination" } else { "a destination" };
            return self.missing(ins, &format!("`{name}` needs {message}"));
        }
        let (dest, sources) = ins.words.split_last().expect("two words");
        if ins.heredocs.iter().any(|h| h.at == dest.at) {
            self.error(ins.at(&dest.at), "heredoc-destination", "The destination cannot be a heredoc");
            return;
        }
        if kind == Kind::Copy {
            for source in sources.iter().filter(|s| context::is_remote(&s.text)) {
                let message = "`COPY` takes only local files; use `ADD` for URLs and Git repositories";
                self.error(ins.at(&source.at), "copy-url", message);
            }
        }
        let folder = |d: &str| {
            let d = d.trim_matches(['"', '\'']);
            d.ends_with(['/', '\\', '}']) || d.contains('$') || matches!(d.rsplit(['/', '\\']).next(), Some("." | ".."))
        };
        if sources.len() > 1 && !folder(&dest.text) {
            let at = ins.at(&dest.at);
            let message = "With several sources the destination is a folder and must end with `/`";
            let fix = Fix { title: "Add `/`".into(), at: at.end..at.end, text: "/".into() };
            self.add(at, Severity::Warning, "destination-folder", message).with_fix(Some(fix));
        }
    }

    fn pairs(&mut self, ins: &Instruction, kind: Kind) {
        let name = kind.name();
        if ins.pairs.is_empty() {
            return self.missing(ins, &format!("`{name}` needs a name"));
        }
        for Pair { key, value, legacy } in &ins.pairs {
            let at = ins.at(&key.at);
            if key.text.is_empty() {
                self.error(ins.at(&(key.at.start..key.at.end + 1)), "missing-name", "The name before `=` is missing");
            } else if kind != Kind::Arg && value.is_none() {
                let message = if *legacy {
                    format!("`{name}` needs a value: `{0}=…`", key.text)
                } else {
                    format!("`=` is missing: write `{0}=value`, and quote a value with spaces", key.text)
                };
                self.error(at, "missing-equals", message);
            } else if let (true, Some(value)) = (legacy, value) {
                let whole = ins.at(&(key.at.start..value.at.end));
                let plain = !value.text.contains(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '\\' | '`'));
                let quoted = if plain { value.text.clone() } else { format!("\"{}\"", value.text) };
                let fixable = plain || !value.text.contains(['"', '\'', '\\', '`']);
                let single = self.doc.source[whole.clone()].lines().count() == 1;
                let text = format!("{}={quoted}", key.text);
                let message = format!("Old form without `=`; write `{name} {}=…`", key.text);
                let fix = Fix { title: format!("Change to `{text}`"), at: whole, text };
                self.add(at, Severity::Weak, "legacy-pair", message).with_fix((fixable && single).then_some(fix));
            }
        }
    }

    fn port(&mut self, ins: &Instruction, word: &Word, i: usize) {
        let at = ins.at(&word.at);
        let Some((text, _)) = self.model.resolve(self.doc, &word.text, i) else { return };
        for text in text.split_whitespace() {
            let (ports, protocol) = text.split_once('/').unwrap_or((text, "tcp"));
            if !["tcp", "udp", "sctp"].contains(&protocol.to_lowercase().as_str()) {
                let message = format!("Unknown protocol `{protocol}`: it is `tcp`, `udp` or `sctp`");
                self.error(at.clone(), "port", message);
                continue;
            }
            let (published, port) = ports.rsplit_once(':').map_or((None, ports), |(h, p)| (Some(h), p));
            let number = |n: &str| n.parse::<u16>().ok().filter(|_| n.bytes().all(|c| c.is_ascii_digit()));
            let valid = match port.split_once('-') {
                Some((a, b)) => number(a).zip(number(b)).is_some_and(|(a, b)| a <= b),
                None => number(port).is_some(),
            };
            if !valid {
                let message =
                    format!("`{port}` is not a port: it is a number up to 65535, or a range such as `8000-8010`");
                self.error(at.clone(), "port", message);
            } else if published.is_some() {
                let message = "`EXPOSE` takes only the container's port. Publish it with `docker run -p` or in Compose";
                self.add(at.clone(), Severity::Warning, "port-mapping", message);
            }
        }
    }

    fn healthcheck(&mut self, ins: &Instruction) {
        let Some(kind) = ins.words.first() else {
            return self.missing(ins, "`HEALTHCHECK` needs `CMD` and a command, or `NONE`");
        };
        let at = ins.at(&kind.at);
        match kind.text.to_uppercase().as_str() {
            "NONE" if ins.words.len() > 1 => {
                let rest = kind.at.end..ins.rest.end;
                let rest = rest.end - ins.word(&rest).trim_start().len()..rest.end;
                self.error(ins.at(&rest), "extra-argument", "`HEALTHCHECK NONE` takes nothing else");
            }
            "NONE" => {}
            "CMD" if ins.words.len() == 1 => {
                self.error(at, "missing-argument", "`HEALTHCHECK CMD` needs a command");
            }
            "CMD" => {}
            _ => {
                let message = "`HEALTHCHECK` is followed by `CMD` and a command, or by `NONE`";
                self.error(at, "healthcheck-type", message);
            }
        }
    }

    fn stage_uses(&mut self) {
        let model = self.model;
        for used in &model.stage_uses {
            let at = used.at.clone();
            if used.kind != StageUseKind::Base && used.stage.is_none() {
                self.unknown_stage(used);
            } else if used.kind != StageUseKind::Base && used.stage >= model.stage_at(used.instruction) {
                let message = if used.stage == model.stage_at(used.instruction) {
                    "A stage cannot copy from itself".to_owned()
                } else {
                    format!("Stage `{}` is declared further down; move it above this one", used.text)
                };
                self.error(at, "later-stage", message);
            }
        }
    }

    fn unknown_stage(&mut self, used: &StageUse) {
        let (at, text) = (used.at.clone(), used.text.trim_matches(['"', '\'']));
        let stages = &self.model.stages;
        if text.contains('$') {
            // `--mount=from=` with a variable is reported with the mount.
            if used.kind == StageUseKind::CopyFrom {
                let message = "`--from` cannot use variables. Add a stage: `FROM image:$VERSION AS name`";
                self.error(at, "from-variable", message);
            }
        } else if used.kind == StageUseKind::CopyFrom && !text.is_empty() && text.bytes().all(|c| c.is_ascii_digit()) {
            let message = match stages.len() {
                0 => "There is no stage yet: a stage starts with `FROM`".to_owned(),
                1 => "There is only stage 0".to_owned(),
                n => format!("There is no stage {text}: stages are numbered from 0 to {}", n - 1),
            };
            self.error(at, "unknown-stage", message);
        } else if let Some(message) = reference_error(text).filter(|_| !text.is_empty()) {
            self.error(at, "image-name", message);
        } else if !text.is_empty() && !text.contains(['/', ':', '@', '.']) && !KNOWN_IMAGES.contains(&text) {
            let near = closest(text, stages.iter().filter_map(|s| s.name.as_deref()));
            let message = format!("There is no stage `{text}`, so Docker takes the image or named context `{text}`");
            let severity = if near.is_some() { Severity::Warning } else { Severity::Weak };
            let fix = near.map(|n| replace(at.clone(), n));
            self.add(at, severity, "unknown-stage", did_you_mean(message, near)).with_fix(fix);
        }
    }

    fn variables(&mut self) {
        let (doc, model) = (self.doc, self.model);
        for error in &model.errors {
            self.error(error.at.clone(), "substitution", error.message.clone());
        }
        for used in model.uses.iter().filter(|u| !u.trigger && !u.handles_missing) {
            let ins = &doc.instructions[used.instruction];
            // The ones of `FROM` are checked with the image name, except for its flags.
            let base = ins.words.first().map(|w| ins.at(&w.at));
            if ins.is(Kind::From) && base.is_some_and(|b| b.start <= used.at.start && used.at.end <= b.end) {
                continue;
            }
            match model.find(doc, &used.name, used.instruction, used.pair) {
                Some(decl) if used.reader == Reader::Container && model.decls[decl].kind == VarKind::Arg => {
                    let kept = |d: &super::model::Decl| d.name == used.name && d.kind == VarKind::Env;
                    if !model.visible(doc, used.instruction, None).any(|(_, d)| kept(d)) && !self.sets(ins, used) {
                        let message = format!(
                            "`{0}` is an `ARG`, which the running container does not have. Add `ENV {0}=${0}`",
                            used.name
                        );
                        self.add(used.at.clone(), Severity::Warning, "arg-at-run-time", message);
                    }
                }
                Some(_) => {}
                None => self.undeclared(used, ins),
            }
        }
    }

    fn sets(&mut self, ins: &Instruction, used: &VarUse) -> bool {
        let doc = self.doc;
        *self.set.entry((used.instruction, used.name.clone())).or_insert_with(|| sets(doc, ins, used))
    }

    fn undeclared(&mut self, used: &VarUse, ins: &Instruction) {
        let (doc, model) = (self.doc, self.model);
        let name = &used.name;
        let global_scope = ins.is(Kind::From) || model.stage_at(used.instruction).is_none();
        if is_predefined(name, global_scope) || (used.reader == Reader::Container && spec::platform_arg(name).is_none())
        {
            return;
        }
        let known = model.global(name).is_some() || spec::platform_arg(name).is_some();
        if used.reader != Reader::Build && (!known || self.sets(ins, used)) {
            return;
        }
        let at = used.at.clone();
        if global_scope {
            let message = format!("There is no `ARG {name}` before this line");
            self.add(at, Severity::Warning, "undeclared-arg", message);
            return;
        }
        let stage = model.stage_at(used.instruction).expect("not in the global scope");
        let from = &doc.instructions[model.stages[stage].instructions.start];
        let declare = Fix {
            title: format!("Add `ARG {name}` to the stage"),
            at: from.span.end..from.span.end,
            text: format!("\nARG {name}"),
        };
        if spec::platform_arg(name).is_some() {
            let message = format!("Add `ARG {name}` to this stage: without it the variable is empty");
            self.add(at, Severity::Warning, "undeclared-arg", message).with_fix(Some(declare));
            return;
        }
        let root = model.root(stage);
        if model.global(name).is_some() {
            // Official images often set the variable named like the version argument: `NODE_VERSION`.
            let in_from = model
                .uses
                .iter()
                .any(|u| u.name == *name && doc.instructions[u.instruction].is(Kind::From) && root == Base::Image);
            let (severity, tail) = match in_from {
                true => (Severity::Weak, ", unless the base image sets it"),
                false => (Severity::Warning, ""),
            };
            let message =
                format!("`ARG {name}` is before the first `FROM`. Repeat it in this stage: here it is empty{tail}");
            self.add(at, severity, "undeclared-arg", message).with_fix(Some(declare));
            return;
        }
        if used.reader != Reader::Build {
            return;
        }
        let elsewhere = model.decls.iter().filter(|d| d.name == *name);
        let later = elsewhere.clone().any(|d| d.stage == Some(stage) && d.instruction > used.instruction);
        let other = elsewhere.filter(|d| d.stage != Some(stage)).find_map(|d| d.stage);
        let maybe = if root == Base::Image { Severity::Weak } else { Severity::Warning };
        if later {
            let message = format!("`{name}` is declared only further down");
            self.add(at, Severity::Warning, "undeclared-variable", message);
        } else if let Some(other) = other {
            let other = model.stages[other].name.as_ref().map_or(format!("stage {other}"), |n| format!("stage `{n}`"));
            let message = format!("`{name}` is declared in {other}, and this stage is not based on it");
            self.add(at, maybe, "undeclared-variable", message);
        } else {
            let names = model.visible(doc, used.instruction, used.pair).map(|(_, d)| d.name.as_str());
            let near = closest(name, names).filter(|_| name.len() > 3);
            if near.is_some() || root == Base::Scratch {
                let message = did_you_mean(format!("`{name}` is not declared"), near);
                self.add(at.clone(), maybe, "undeclared-variable", message).with_fix(near.map(|n| replace(at, n)));
            }
        }
    }
}

/// Whether the script that reads the variable may set it as well, or loads a file that can.
fn sets(doc: &Document, ins: &Instruction, used: &VarUse) -> bool {
    let bodies = ins.heredocs.iter().map(|h| &doc.source[h.body.clone()]);
    let texts = std::iter::once(ins.code.text.as_str()).chain(bodies);
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    for text in texts {
        if text.contains(". /") || text.contains(". ./") || text.contains("source ") || text.contains("eval ") {
            return true;
        }
        for (i, _) in text.match_indices(used.name.as_str()) {
            let (before, after) = (&text[..i], &text[i + used.name.len()..]);
            let whole = !before.ends_with(word) && !after.starts_with(word);
            if whole && !before.ends_with('$') && !before.ends_with("${") {
                return true;
            }
        }
    }
    false
}

fn is_mount_key(key: &str) -> bool {
    spec::MOUNT_KEYS.iter().any(|(k, ..)| k.eq_ignore_ascii_case(key))
}

fn or_name(ins: &Instruction) -> Span {
    if ins.rest.is_empty() { ins.name.clone() } else { ins.rest.clone() }
}

fn is_upper(s: &str) -> bool {
    !s.bytes().any(|c| c.is_ascii_lowercase())
}

fn is_lower(s: &str) -> bool {
    !s.bytes().any(|c| c.is_ascii_uppercase())
}

fn replace(at: Span, text: &str) -> Fix {
    Fix { title: format!("Change to `{text}`"), at, text: text.to_owned() }
}

fn did_you_mean(message: String, near: Option<&str>) -> String {
    match near {
        Some(near) => format!("{message}. Did you mean `{near}`?"),
        None => message,
    }
}

fn listed(options: &[&str]) -> String {
    let quoted: Vec<String> = options.iter().map(|o| format!("`{o}`")).collect();
    match quoted.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} or {last}", rest.join(", ")),
        _ => quoted.concat(),
    }
}

/// Go's `time.ParseDuration`, in nanoseconds; `None` when it is not a duration or is below zero.
fn duration_nanos(text: &str) -> Option<f64> {
    let mut rest = text.strip_prefix('+').unwrap_or(text);
    if rest == "0" {
        return Some(0.0);
    }
    if rest.is_empty() {
        return None;
    }
    let mut total = 0.0;
    while !rest.is_empty() {
        let digits = rest.bytes().position(|c| !c.is_ascii_digit() && c != b'.')?;
        let number: f64 = rest[..digits].parse().ok()?;
        rest = &rest[digits..];
        let units =
            [("ns", 1.0), ("us", 1e3), ("µs", 1e3), ("μs", 1e3), ("ms", 1e6), ("s", 1e9), ("m", 6e10), ("h", 3.6e12)];
        let (unit, scale) = units.into_iter().find(|(u, _)| rest.starts_with(u))?;
        rest = &rest[unit.len()..];
        total += number * scale;
    }
    Some(total)
}

fn is_mode(text: &str) -> bool {
    if text.bytes().all(|c| c.is_ascii_digit()) {
        return u32::from_str_radix(text, 8).is_ok_and(|n| n <= 0o7777);
    }
    text.split(',').all(|part| {
        let rest = part.trim_start_matches(['u', 'g', 'o', 'a']);
        rest.starts_with(['+', '-', '='])
            && rest.chars().all(|c| matches!(c, '+' | '-' | '=' | 'r' | 'w' | 'x' | 'X' | 's' | 't' | 'u' | 'g' | 'o'))
    })
}

/// Why `text` is not an image reference.
pub(super) fn reference_error(text: &str) -> Option<String> {
    let (name, digest) = text.split_once('@').map_or((text, None), |(n, d)| (n, Some(d)));
    if let Some(digest) = digest {
        let (algorithm, hex) = digest.split_once(':').unwrap_or((digest, ""));
        let valid = hex.len() >= 32 && hex.bytes().all(|c| c.is_ascii_hexdigit());
        if !valid || (algorithm == "sha256" && hex.len() != 64) {
            return Some("The digest is not complete: it is `sha256:` and 64 hexadecimal digits".into());
        }
    }
    let (name, tag) = match name.rsplit_once(':') {
        Some((n, t)) if !t.contains('/') => (n, Some(t)),
        _ => (name, None),
    };
    if let Some(tag) = tag {
        let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
        if tag.is_empty() {
            return Some("The tag after `:` is missing".into());
        }
        if tag.len() > 128 || !word(tag.as_bytes()[0]) || !tag.bytes().all(|c| word(c) || c == b'.' || c == b'-') {
            return Some(format!("`{tag}` is not a valid tag"));
        }
    }
    let path = match name.split_once('/') {
        Some((host, rest)) if host.contains(['.', ':']) || host == "localhost" || !is_lower(host) => rest,
        _ => name,
    };
    if !is_lower(path) {
        return Some("Image names are in lower case".into());
    }
    let part = |p: &str| {
        let edge = |c: Option<u8>| c.is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
        edge(p.bytes().next())
            && edge(p.bytes().last())
            && p.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"._-".contains(&c))
            && !p.contains("..")
            && !p.contains("___")
    };
    (!path.split('/').all(part)).then(|| format!("`{text}` is not a valid image name"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations() {
        assert_eq!(duration_nanos("1m30s"), Some(9e10));
        assert_eq!(duration_nanos("1.5h"), Some(5.4e12));
        assert_eq!(duration_nanos("0"), Some(0.0));
        assert!(["30", "s", "1x", ""].into_iter().all(|t| duration_nanos(t).is_none()));
    }

    #[test]
    fn references() {
        let ok = [
            "alpine",
            "node:20-alpine",
            "ghcr.io/a/b_c:v1",
            "localhost:5000/x",
            "a/b@sha256:0123456789012345678901234567890123456789012345678901234567890123",
        ];
        assert_eq!(ok.iter().filter_map(|t| reference_error(t)).collect::<Vec<_>>(), Vec::<String>::new());
        assert!(["Alpine", "a:", "a:-x", "a@sha256:12", "a//b", "-a"].iter().all(|t| reference_error(t).is_some()));
    }

    #[test]
    fn modes() {
        assert!(["755", "0644", "u=rwX,go=rX", "+x", "a+r"].into_iter().all(is_mode));
        assert!(!["888", "77777", "rwx"].into_iter().any(is_mode));
    }
}
