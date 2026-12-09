//! Docker Compose files in the editor: Go to Declaration and completion of the internal references (`depends_on`,
//! `links`, `volumes_from`, `extends.service`, `networks`, `volumes`, `configs`, `secrets`) to the top-level
//! declarations, and the gutter run icons on `services:` (up all) and each service (up it). Schema completion and
//! validation come from `yaml-language-server`. Offsets are bytes into the text.

use ide_run::RunConfig;
use std::collections::BTreeMap;
use std::path::Path;

/// The part of a file read to tell whether it is a Compose file.
const SCAN_LIMIT: usize = 64 * 1024;

const TOP_SECTIONS: [&str; 7] = ["version", "name", "networks", "volumes", "configs", "secrets", "include"];

pub fn is_yaml(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("yml") || e.eq_ignore_ascii_case("yaml"))
}

/// `docker-compose.yml`, `compose.prod.yaml`…: a YAML file whose name says Compose.
pub fn is_named(path: &Path) -> bool {
    is_yaml(path)
        && path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.to_ascii_lowercase().contains("compose"))
}

/// Whether `path` holding `text` is a Compose file: by its name, or a YAML file whose top-level keys are Compose's
/// with a `services:` mapping.
pub fn is_compose(path: &Path, text: &str) -> bool {
    is_yaml(path) && (is_named(path) || is_compose_content(text))
}

fn is_compose_content(text: &str) -> bool {
    let mut end = text.len().min(SCAN_LIMIT);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let mut services = false;
    for line in text[..end].lines().take(600).map(|l| l.trim_end_matches('\r')) {
        if line.trim().is_empty() || line.trim_start().starts_with('#') || line.starts_with([' ', '\t']) {
            continue;
        }
        if line == "---" || line == "..." {
            continue;
        }
        let Some((key, _)) = key_of(line) else { return false };
        if key == "services" {
            services = true;
        } else if !TOP_SECTIONS.contains(&key) && !key.starts_with("x-") {
            return false;
        }
    }
    services
}

/// A name declared under one of the top-level sections, with the byte range of the name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Declaration {
    pub name: String,
    pub line: usize,
    pub from: usize,
    pub to: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Section {
    Services,
    Networks,
    Volumes,
    Configs,
    Secrets,
}

impl Section {
    fn of(key: &str) -> Option<Self> {
        Some(match key {
            "services" => Self::Services,
            "networks" => Self::Networks,
            "volumes" => Self::Volumes,
            "configs" => Self::Configs,
            "secrets" => Self::Secrets,
            _ => return None,
        })
    }

    fn noun(self) -> &'static str {
        match self {
            Self::Services => "service",
            Self::Networks => "network",
            Self::Volumes => "volume",
            Self::Configs => "config",
            Self::Secrets => "secret",
        }
    }
}

/// The declarations of a Compose file, by section, in file order.
#[derive(Clone, Debug, Default)]
pub struct Model {
    pub sections: BTreeMap<Section, Vec<Declaration>>,
}

impl Model {
    pub fn get(&self, section: Section, name: &str) -> Option<&Declaration> {
        self.sections.get(&section)?.iter().find(|d| d.name == name)
    }

    pub fn names(&self, section: Section) -> Vec<&str> {
        self.sections.get(&section).map(|d| d.iter().map(|d| d.name.as_str()).collect()).unwrap_or_default()
    }
}

/// `line` up to its `#` comment (one outside quotes, after a blank or at the start).
fn code_of(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut quote = None;
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        match quote {
            Some(q) => {
                if c == b'\\' && q == b'"' {
                    i += 1;
                } else if c == q {
                    quote = None;
                }
            }
            None if c == b'"' || c == b'\'' => quote = Some(c),
            None if c == b'#' && (i == 0 || bytes[i - 1].is_ascii_whitespace()) => return &line[..i],
            None => {}
        }
        i += 1;
    }
    line
}

fn is_name_byte(c: u8) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-')
}

/// The mapping key at the start of `s` (quoted or plain) followed by `:`, and the byte range of the name in `s`.
fn key_of(s: &str) -> Option<(&str, std::ops::Range<usize>)> {
    let (name, range, rest) = match s.as_bytes().first()? {
        q @ (b'"' | b'\'') => {
            let close = s[1..].find(*q as char)? + 1;
            (&s[1..close], 1..close, &s[close + 1..])
        }
        _ => {
            let end = s.bytes().position(|c| !is_name_byte(c)).unwrap_or(s.len());
            (&s[..end], 0..end, &s[end..])
        }
    };
    if name.is_empty() {
        return None;
    }
    let rest = rest.trim_start_matches([' ', '\t']);
    (rest.starts_with(':') && rest[1..].chars().next().is_none_or(char::is_whitespace)).then_some((name, range))
}

fn indent(s: &str) -> usize {
    s.len() - s.trim_start().len()
}

fn lines(text: &str) -> Vec<&str> {
    text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect()
}

pub fn parse(text: &str) -> Model {
    let mut model = Model::default();
    let mut section = None;
    let mut child_indent = None;
    let mut offset = 0;
    for (i, raw) in text.split('\n').enumerate() {
        let code = code_of(raw.strip_suffix('\r').unwrap_or(raw));
        if !code.trim().is_empty() {
            let lead = indent(code);
            if lead == 0 {
                section = key_of(code).and_then(|(k, _)| Section::of(k));
                child_indent = None;
            } else if let Some(section) = section {
                let want = *child_indent.get_or_insert(lead);
                if lead == want
                    && let Some((name, range)) = key_of(&code[lead..])
                {
                    let from = offset + lead + range.start;
                    let decl = Declaration { name: name.to_owned(), line: i, from, to: from + name.len() };
                    model.sections.entry(section).or_default().push(decl);
                }
            }
        }
        offset += raw.len() + 1;
    }
    model
}

/// The keys of the mappings that enclose a line indented `target`, outermost first (`services`, `web`,
/// `depends_on`), and the line of the innermost.
fn ancestors(lines: &[&str], line: usize, target: usize) -> (Vec<String>, Option<usize>) {
    let mut path = Vec::new();
    let mut current = target;
    let mut parent = None;
    for i in (0..line).rev() {
        let code = code_of(lines[i]);
        if code.trim().is_empty() {
            continue;
        }
        let lead = indent(code);
        let rest = &code[lead..];
        if let Some(item) = rest.strip_prefix("- ") {
            let item_lead = indent(item);
            if let Some((key, _)) = key_of(&item[item_lead..])
                && lead + 2 + item_lead < current
            {
                path.insert(0, key.to_owned());
                parent.get_or_insert(i);
                current = lead;
            }
            continue;
        }
        if lead < current
            && let Some((key, _)) = key_of(rest)
        {
            path.insert(0, key.to_owned());
            parent.get_or_insert(i);
            current = lead;
            if current == 0 {
                break;
            }
        }
    }
    (path, parent)
}

/// The line holding byte `offset`, and where that line starts.
fn line_at(text: &str, offset: usize) -> (usize, usize) {
    let offset = offset.min(text.len());
    let start = text[..offset].rfind('\n').map_or(0, |at| at + 1);
    (text[..start].matches('\n').count(), start)
}

/// The name around byte `col` of `code`.
fn word_at(code: &str, col: usize) -> Option<(usize, usize)> {
    let bytes = code.as_bytes();
    let col = col.min(bytes.len());
    let start = (0..col).rev().take_while(|&i| is_name_byte(bytes[i])).last().unwrap_or(col);
    let end = (col..bytes.len()).find(|&i| !is_name_byte(bytes[i])).unwrap_or(bytes.len());
    (start < end).then_some((start, end))
}

/// The section a reference at this place of a service names: `services.<svc>.<key>` with the key of `path[2]`.
fn referenced(path: &[String], value_key: Option<&str>) -> Option<Section> {
    let [top, _, key, ..] = path else { return None };
    if top != "services" || path.len() != 3 {
        return None;
    }
    match (key.as_str(), value_key) {
        ("depends_on" | "links" | "volumes_from", None) => Some(Section::Services),
        ("extends", Some("service")) => Some(Section::Services),
        ("networks", None) => Some(Section::Networks),
        ("volumes", None | Some("source")) => Some(Section::Volumes),
        ("configs", None | Some("source")) => Some(Section::Configs),
        ("secrets", None | Some("source")) => Some(Section::Secrets),
        _ => None,
    }
}

/// The declaration a service, network, volume, config or secret reference at byte `offset` names.
pub fn resolve(text: &str, offset: usize) -> Option<(Declaration, std::ops::Range<usize>)> {
    let all = lines(text);
    let (row, start) = line_at(text, offset);
    let code = code_of(all.get(row)?);
    if offset - start > code.len() {
        return None;
    }
    let (from, to) = word_at(code, offset - start)?;
    let word = &code[from..to];
    let lead = indent(code);
    let rest = &code[lead..];
    // `- db`, `- db:` (a long-form list item), `db:` (a mapping key), or `service: db` (a value).
    let (target, value_key) = if let Some(item) = rest.strip_prefix("- ") {
        let item = item.trim_start();
        match key_of(item) {
            Some((key, _)) if key != word => (lead + 2, Some(key)),
            _ => (lead + 1, None),
        }
    } else {
        match key_of(rest) {
            Some((key, _)) if key == word => (lead, None),
            Some((key, _)) => (lead + 1, Some(key)),
            None => (lead, None),
        }
    };
    // A value after a key belongs to the key's own mapping: its parent is the section.
    let (path, _) = ancestors(&all, row, if value_key.is_some() { lead.max(1) } else { target });
    let section = referenced(&path, value_key)?;
    // `- ./data:/var/lib` is a bind mount, `- cache:/data` names a volume.
    if section == Section::Volumes && value_key.is_none() && from > 0 && code.as_bytes()[from - 1] == b'/' {
        return None;
    }
    let decl = parse(text).get(section, word)?.clone();
    Some((decl, start + from..start + to))
}

/// A completion of a reference: the text shown and inserted, and what it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub label: String,
    pub insert: String,
    pub detail: &'static str,
}

/// The references that complete at byte `offset`, and the byte range they replace.
pub fn complete(text: &str, offset: usize) -> Option<(std::ops::Range<usize>, Vec<Item>)> {
    let all = lines(text);
    let (row, start) = line_at(text, offset);
    let line = all.get(row)?;
    let code = code_of(line);
    let col = offset - start;
    if col > code.len() {
        return None;
    }
    let (before, after) = code.split_at(col);
    let typed = before.len() - before.bytes().rev().take_while(|c| is_name_byte(*c)).count();
    let prefix_start = typed;
    let end = col + after.bytes().take_while(|c| is_name_byte(*c)).count();
    let head = before[..prefix_start].trim_end();
    let lead = indent(before);
    let model = parse(text);
    let range = start + prefix_start..start + end;
    let items = |section: Section, except: Option<&str>, suffix: &str| -> Vec<Item> {
        let mut names: Vec<&str> = model.names(section).into_iter().filter(|n| Some(*n) != except).collect();
        if section == Section::Networks && !names.contains(&"default") {
            names.push("default");
        }
        names
            .into_iter()
            .map(|n| Item { label: n.to_owned(), insert: format!("{n}{suffix}"), detail: section.noun() })
            .collect()
    };
    // `key: <ref>`: `extends.service` and a long-form mount's `source`.
    if let Some(key_part) = head.strip_suffix(':') {
        let key_part = key_part.trim_start();
        let key_part = key_part.strip_prefix("- ").map_or(key_part, str::trim_start);
        let (key, _) = key_of(&format!("{key_part}:"))
            .map(|(k, r)| (k.to_owned(), r))
            .filter(|(_, r)| r.end == key_part.len() || key_part.as_bytes().get(r.end) == Some(&b'"'))?;
        let (path, _) = ancestors(&all, row, lead.max(1));
        let section = referenced(&path, Some(&key))?;
        let current = (section == Section::Services).then(|| path[1].as_str());
        return Some((range, items(section, current, "")));
    }
    // `- <ref>`
    if head.trim_start() == "-" {
        let (path, _) = ancestors(&all, row, lead + 1);
        let section = referenced(&path, None)?;
        let suffix = if section == Section::Volumes && !after[end - col..].starts_with(':') { ":" } else { "" };
        let current = (section == Section::Services).then(|| path[1].as_str());
        return Some((range, items(section, current, suffix)));
    }
    // A key of the long form of `depends_on` or `networks`.
    if head.is_empty() {
        let (path, parent) = ancestors(&all, row, lead);
        let section = referenced(&path, None).filter(|_| matches!(path[2].as_str(), "depends_on" | "networks"))?;
        let parent_indent = parent.map(|p| indent(code_of(all[p])));
        let siblings: Vec<&str> = all
            .iter()
            .enumerate()
            .skip(parent.map_or(0, |p| p + 1))
            .filter(|(i, _)| *i != row)
            .map(|(_, l)| code_of(l))
            .filter(|l| !l.trim().is_empty())
            .take_while(|l| parent_indent.is_none_or(|p| indent(l) > p))
            .filter(|l| indent(l) == lead)
            .filter_map(|l| key_of(&l[lead..]).map(|(k, _)| k))
            .collect();
        let colon = after[end - col..].trim_start().starts_with(':');
        let current = path[1].clone();
        let list = items(section, Some(&current), "")
            .into_iter()
            .filter(|i| !siblings.contains(&i.label.as_str()))
            .map(|mut i| {
                if !colon {
                    i.insert = match section {
                        Section::Services => format!("{}:\n{}  condition: service_started", i.label, " ".repeat(lead)),
                        _ => format!("{}:", i.label),
                    };
                }
                i
            })
            .collect();
        return Some((range, list));
    }
    None
}

/// A gutter run icon: its row, and the service it starts (`None`: all of them, on `services:`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub row: u32,
    pub service: Option<String>,
}

pub fn targets(text: &str) -> Vec<Target> {
    let model = parse(text);
    let Some(services) = model.sections.get(&Section::Services) else { return Vec::new() };
    let top = lines(text).iter().position(|l| key_of(code_of(l)).is_some_and(|(k, _)| k == "services"));
    top.map(|row| Target { row: row as u32, service: None })
        .into_iter()
        .chain(services.iter().map(|d| Target { row: d.line as u32, service: Some(d.name.clone()) }))
        .collect()
}

/// What the Run menu of a target says.
pub fn title(service: Option<&str>) -> String {
    match service {
        None => "Compose Up (All Services)".into(),
        Some(s) => format!("Compose Up '{s}'"),
    }
}

/// The temporary Docker Compose configuration a gutter icon runs: `docker compose -f <file> up [<service>]` in the
/// file's folder, in the Run window.
pub fn config(file: &Path, rel: &str, service: Option<&str>) -> Option<RunConfig> {
    let name = file.file_name()?.to_string_lossy().into_owned();
    let mut args = vec!["compose".to_owned(), "-f".into(), name.clone(), "up".into()];
    args.extend(service.map(str::to_owned));
    // Stop takes the Compose project down, as the Docker Compose configuration does.
    let extras = ide_run::RunExtras {
        stop_command: Some(format!("docker compose -f {} down", ide_ssh::shell::quote(&name))),
        ..Default::default()
    };
    Some(RunConfig {
        id: match service {
            Some(s) => format!("docker:compose:{rel}:{s}"),
            None => format!("docker:compose:{rel}"),
        },
        name: match service {
            Some(s) => format!("{rel}: {s}"),
            None => format!("{rel}: Compose Deployment"),
        },
        kind: "docker-compose".into(),
        command: "docker".into(),
        args,
        cwd: Some(file.parent()?.to_path_buf().into()),
        env: Default::default(),
        detected: false,
        is_test: false,
        debug_adapter: None,
        allow_parallel: false,
        extras,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = "\
name: demo
services:
  web:
    image: nginx # the front
    depends_on:
      - db
      - \"cache\"
    networks:
      - front
    volumes:
      - data:/var/lib/data
      - ./site:/usr/share/nginx/html
    configs:
      - source: app_config
        target: /etc/app.conf
    secrets:
      - token
  db:
    image: postgres
    extends:
      service: base
    depends_on:
      cache:
        condition: service_healthy
  cache:
    image: redis
  base:
    image: busybox
networks:
  front: {}
volumes:
  data:
configs:
  app_config:
    file: ./app.conf
secrets:
  \"token\":
    file: ./token.txt
";

    /// Inside `word`, where it first occurs in `needle`.
    fn at(needle: &str, word: &str) -> usize {
        FILE.find(needle).unwrap() + needle.find(word).unwrap() + 1
    }

    fn resolved(needle: &str, word: &str) -> Option<(String, usize)> {
        resolve(FILE, at(needle, word)).map(|(d, _)| (d.name, d.line))
    }

    #[test]
    fn declarations_are_read_per_section() {
        let model = parse(FILE);
        assert_eq!(model.names(Section::Services), ["web", "db", "cache", "base"]);
        assert_eq!(model.names(Section::Secrets), ["token"]);
        let db = model.get(Section::Services, "db").unwrap();
        assert_eq!((&FILE[db.from..db.to], db.line), ("db", 17));
        let token = model.get(Section::Secrets, "token").unwrap();
        assert_eq!(&FILE[token.from..token.to], "token");
    }

    #[test]
    fn references_resolve_to_their_declarations() {
        assert_eq!(resolved("- db", "db"), Some(("db".into(), 17)), "depends_on list");
        assert_eq!(resolved("\"cache\"", "cache"), Some(("cache".into(), 24)), "quoted list item");
        assert_eq!(resolved("- front", "front"), Some(("front".into(), 29)), "networks");
        assert_eq!(resolved("data:/var", "data"), Some(("data".into(), 31)), "named volume");
        assert_eq!(resolved("./site:", "site"), None, "a bind mount names no volume");
        assert_eq!(resolved("source: app_config", "app_config"), Some(("app_config".into(), 33)), "a long-form source");
        assert_eq!(resolved("- token", "token"), Some(("token".into(), 36)), "secrets");
        assert_eq!(resolved("service: base", "base"), Some(("base".into(), 26)), "extends.service");
        assert_eq!(resolved("cache:\n        condition", "cache"), Some(("cache".into(), 24)), "long-form depends_on");
        assert_eq!(resolved("image: nginx", "nginx"), None, "an image is no reference");
        assert_eq!(resolved("# the front", "front"), None, "inside a comment");
        let (_, origin) = resolve(FILE, at("- db", "db")).unwrap();
        assert_eq!(&FILE[origin], "db");
    }

    fn labels(text: &str, offset: usize) -> Vec<String> {
        complete(text, offset).map(|(_, items)| items.into_iter().map(|i| i.insert).collect()).unwrap_or_default()
    }

    #[test]
    fn references_complete_from_the_declarations() {
        let text = FILE.replacen("      - db\n", "      - d\n", 1);
        let after_d = text.find("- d\n").unwrap() + 3;
        assert_eq!(labels(&text, after_d), ["db", "cache", "base"], "other services, not web itself");
        let (range, _) = complete(&text, after_d).unwrap();
        assert_eq!(&text[range], "d");
        let net = FILE.find("- front").unwrap() + 2;
        assert_eq!(labels(FILE, net), ["front", "default"]);
        let vol = FILE.find("- data:").unwrap() + 2;
        assert_eq!(labels(FILE, vol), ["data"], "the colon is there already");
        let text = FILE.replacen("      service: base", "      service: ", 1);
        let value = text.find("service: \n").unwrap() + 9;
        assert_eq!(labels(&text, value), ["web", "cache", "base"]);
        let text = FILE.replacen("      cache:\n        condition: service_healthy\n", "      ca\n", 1);
        let key = text.find("      ca\n").unwrap() + 8;
        assert_eq!(
            labels(&text, key),
            [
                "web:\n        condition: service_started",
                "cache:\n        condition: service_started",
                "base:\n        condition: service_started"
            ]
        );
        assert!(complete(FILE, FILE.find("nginx").unwrap() + 2).is_none());
    }

    #[test]
    fn compose_files_are_told_by_name_or_content() {
        assert!(is_compose(Path::new("docker-compose.yml"), ""));
        assert!(is_compose(Path::new("deploy/stack.yaml"), FILE));
        assert!(!is_compose(Path::new(".github/workflows/ci.yml"), "name: ci\non: push\njobs:\n  a: {}\n"));
        assert!(!is_compose(Path::new("values.yaml"), "replicas: 2\n"));
    }

    #[test]
    fn the_gutter_runs_all_services_or_one() {
        let found = targets(FILE);
        assert_eq!(found[0], Target { row: 1, service: None });
        assert_eq!(found[1], Target { row: 2, service: Some("web".into()) });
        assert_eq!(found.len(), 5);
        let config = config(Path::new("/p/docker-compose.yml"), "docker-compose.yml", Some("web")).unwrap();
        assert_eq!(
            (config.command.as_str(), config.args.join(" ")),
            ("docker", "compose -f docker-compose.yml up web".into())
        );
        assert_eq!(config.cwd.unwrap().0, Path::new("/p"));
        assert_eq!(config.extras.stop_command.as_deref(), Some("docker compose -f docker-compose.yml down"));
        assert_eq!(title(Some("web")), "Compose Up 'web'");
    }
}
