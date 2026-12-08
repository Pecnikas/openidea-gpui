//! YAML from the syntax tree, for what yaml-language-server does not answer: anchors and
//! aliases (its definition lands on the anchored value, not the name; it has no highlights
//! or usages), the names of a dialect (GitHub Actions and GitLab CI jobs, Docker Compose
//! services, networks, volumes, configs and secrets, OpenAPI components) and its local links
//! (`uses: ./…`, `include: local`, `$ref: common.yaml#/Pet`), and the key path at a position
//! for Copy Reference.

use super::blocking;
use crate::Host;
use ide_core::settings::JsonSchemaMapping;
use ide_core::{DocId, IdeResult, Location, Pos, Range};
use ide_language::{YamlAnchor, YamlDialect, YamlKeyStep, YamlName, YamlNameKind, YamlNames};
use ide_lsp::types::{CompletionItem, CompletionKind, Highlight, HighlightKind, References};
use ide_lsp::{NO_SCHEMA_URL, YamlSchema};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// What the syntax tree knows at a position of a YAML document.
enum Found {
    Anchor(YamlAnchor),
    Name(YamlNames, YamlName),
    /// A local link as written, resolved by [`resolve`] once the tree is let go.
    Link(YamlDialect, String),
    Path(PathBuf, Range),
}

/// The dialect of the YAML file at `path`, from its location; Compose also by its content.
fn dialect(path: &Path, text: &str) -> Option<YamlDialect> {
    let path = path.to_string_lossy().replace('\\', "/");
    if !path.ends_with(".yml") && !path.ends_with(".yaml") {
        return None;
    }
    let (dir, name) = path.rsplit_once('/').unwrap_or(("", &path));
    if dir.ends_with("/.github/workflows") {
        return Some(YamlDialect::GithubWorkflow);
    }
    let gitlab =
        name.ends_with(".gitlab-ci.yml") || name.ends_with(".gitlab-ci.yaml") || name.starts_with(".gitlab-ci.");
    if gitlab || dir.contains("/.gitlab/ci") {
        return Some(YamlDialect::GitlabCi);
    }
    // A spec, or a file a spec's `$ref`s point into.
    let spec = text.lines().any(|l| l.starts_with("openapi:") || l.starts_with("swagger:"));
    if spec || text.contains("$ref:") {
        return Some(YamlDialect::OpenApi);
    }
    let compose = ide_lsp::is_named_compose_file(Path::new(&path)) || ide_lsp::is_compose_content(text);
    compose.then_some(YamlDialect::Compose)
}

/// The keys whose values name jobs, for completion.
fn job_keys(dialect: YamlDialect) -> &'static [&'static str] {
    match dialect {
        YamlDialect::GithubWorkflow => &["needs"],
        YamlDialect::GitlabCi => &["extends", "needs", "dependencies"],
        YamlDialect::Compose | YamlDialect::OpenApi => &[],
    }
}

const MAX_LINKED_BYTES: u64 = 4 << 20;

/// The text of the regular file `path` when it is no larger than [`MAX_LINKED_BYTES`]: a link may
/// name a device or a pipe.
fn read_linked(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_LINKED_BYTES {
        return None;
    }
    std::fs::read_to_string(path).ok()
}

/// The text of YAML file `path`: as open in the editor, else as saved.
fn text_of(project: &crate::Project, path: &Path) -> Option<String> {
    match project.documents.by_path(path) {
        Some(doc) => project.documents.text_snapshot(doc).ok().map(|s| s.text.to_string()),
        None => read_linked(path),
    }
}

/// Where a local link of `dialect` in `file` leads, as its tool resolves it: GitHub Actions
/// from the repository root (the folder holding `.github`), a folder by its `action.yml`;
/// GitLab CI from the repository root (the project's `root` outside a repository); an
/// OpenAPI `$ref` from `file`'s folder, then its JSON Pointer within the target.
fn resolve(
    dialect: YamlDialect,
    project: &crate::Project,
    syntax: &ide_language::Syntax,
    file: &Path,
    written: &str,
) -> Option<(PathBuf, Range)> {
    let root = project.root.as_path();
    let target = match dialect {
        YamlDialect::GithubWorkflow => {
            let root = file.parent()?.parent()?.parent()?;
            let target = root.join(written.trim_start_matches("./"));
            if target.is_file() {
                Some(target)
            } else {
                ["action.yml", "action.yaml"].into_iter().map(|f| target.join(f)).find(|f| f.is_file())
            }
        }
        // `include: local` paths are from the repository root, with or without a leading `/`.
        YamlDialect::GitlabCi => {
            let repository = file.ancestors().skip(1).find(|d| d.join(".git").exists()).unwrap_or(root);
            Some(repository.join(written.trim_start_matches('/'))).filter(|t| t.is_file())
        }
        YamlDialect::Compose => None,
        YamlDialect::OpenApi => {
            let (relative, pointer) = written.split_once('#').unwrap_or((written, ""));
            let target = if relative.is_empty() { file.to_path_buf() } else { file.parent()?.join(relative) };
            let text = text_of(project, &target)?;
            let yaml = ide_core::LanguageId::new("yaml");
            let range = syntax.with_parsed(&yaml, &text, &|| false, |t| t.yaml_pointer(pointer)).ok()??;
            return Some((target, range));
        }
    }?;
    Some((target, Range::default()))
}

/// `links`: also resolve a local link, which reads its target.
async fn found_at(host: &Host, window: &str, doc: DocId, pos: Pos, links: bool) -> Option<(PathBuf, Found)> {
    let project = host.project(window).ok()?;
    let syntax = host.syntax();
    blocking(move || {
        let snap = project.documents.text_snapshot(doc)?;
        if snap.large || snap.language.as_str() != "yaml" {
            return Ok(None);
        }
        let path = project.documents.identity(doc)?.0;
        let dialect = dialect(&path, &snap.text);
        let found = project
            .syntax
            .with_parsed(doc, &snap.language, snap.version, &snap.text, &|| false, |t| {
                if let Some(anchor) = t.yaml_anchor_at(pos) {
                    return Some(Found::Anchor(anchor));
                }
                let names = t.yaml_names(dialect?);
                if let Some(name) = names.at(pos).cloned() {
                    return Some(Found::Name(names, name));
                }
                Some(Found::Link(dialect?, names.path_at(pos)?.to_owned()))
            })
            .ok()
            .flatten();
        let found = match found {
            Some(Found::Link(dialect, written)) if links => {
                resolve(dialect, &project, &syntax, &path, &written).map(|(target, range)| Found::Path(target, range))
            }
            found => found,
        };
        Ok(found.map(|found| (path, found)))
    })
    .await
    .ok()
    .flatten()
}

pub(crate) async fn definition(host: &Host, window: &str, doc: DocId, pos: Pos) -> Option<Vec<Location>> {
    let (path, found) = found_at(host, window, doc, pos, true).await?;
    Some(match found {
        Found::Anchor(anchor) => vec![Location::file(path, anchor.definition)],
        Found::Name(names, name) => {
            names.declarations_of(&name).map(|d| Location::file(path.clone(), d.range)).collect()
        }
        Found::Path(target, range) => vec![Location::file(target, range)],
        Found::Link(..) => return None,
    })
}

pub(crate) async fn highlights(host: &Host, window: &str, doc: DocId, pos: Pos) -> Option<Vec<Highlight>> {
    let (definitions, uses) = match found_at(host, window, doc, pos, false).await?.1 {
        Found::Anchor(anchor) => (vec![anchor.definition], anchor.aliases),
        Found::Name(names, name) => (
            names.declarations_of(&name).map(|d| d.range).collect(),
            names.references_of(&name).map(|r| r.range).collect(),
        ),
        Found::Path(..) | Found::Link(..) => return None,
    };
    let written = definitions.into_iter().map(|range| Highlight { range, kind: HighlightKind::Write });
    Some(written.chain(uses.into_iter().map(|range| Highlight { range, kind: HighlightKind::Read })).collect())
}

pub(crate) async fn references(
    host: &Host,
    window: &str,
    doc: DocId,
    pos: Pos,
    include_declaration: bool,
    project_wide: bool,
) -> Option<References> {
    let (path, found) = found_at(host, window, doc, pos, false).await?;
    let mut elsewhere = Vec::new();
    let (definitions, uses): (Vec<Range>, Vec<Range>) = match found {
        Found::Anchor(anchor) => (vec![anchor.definition], anchor.aliases),
        Found::Name(names, name) => {
            if project_wide && name.kind == YamlNameKind::Component {
                elsewhere = incoming_refs(host, window, path.clone(), name.name.clone()).await;
            }
            (
                names.declarations_of(&name).map(|d| d.range).collect(),
                names.references_of(&name).map(|r| r.range).collect(),
            )
        }
        Found::Path(..) | Found::Link(..) => return None,
    };
    let definitions = definitions.into_iter().filter(|_| include_declaration);
    let mut locations: Vec<Location> = definitions.chain(uses).map(|r| Location::file(path.clone(), r)).collect();
    locations.extend(elsewhere);
    Some(References { locations, ..Default::default() })
}

/// The `$ref`s of `text`, the YAML file `file`, to component `pointer` of the file `target`.
fn refs_to(syntax: &ide_language::Syntax, file: &Path, text: &str, target: &Path, pointer: &str) -> Vec<Range> {
    let yaml = ide_core::LanguageId::new("yaml");
    let names = syntax.with_parsed(&yaml, text, &|| false, |t| t.yaml_names(YamlDialect::OpenApi)).unwrap_or_default();
    let same = |a: &Path, b: &Path| {
        a == b || dunce::canonicalize(a).ok().zip(dunce::canonicalize(b).ok()).is_some_and(|(a, b)| a == b)
    };
    names
        .paths
        .into_iter()
        .filter(|(written, _)| {
            let Some((relative, to)) = written.split_once('#') else { return false };
            to == pointer && !relative.is_empty() && file.parent().is_some_and(|d| same(&d.join(relative), target))
        })
        .map(|(_, range)| range)
        .collect()
}

/// The `$ref`s in the project's other YAML files to component `pointer` of the file `target`.
async fn incoming_refs(host: &Host, window: &str, target: PathBuf, pointer: String) -> Vec<Location> {
    let Ok(project) = host.project(window) else { return Vec::new() };
    let syntax = host.syntax();
    blocking(move || {
        let found = std::sync::Mutex::new(Vec::new());
        ide_vfs::walk_files(&project.root, &project.search_excludes_in(&project.root), |file| {
            let yaml = file.extension().and_then(|e| e.to_str()).is_some_and(|e| matches!(e, "yaml" | "yml"));
            if !yaml || file == target {
                return;
            }
            let Some(text) = text_of(&project, file).filter(|t| t.contains("$ref")) else { return };
            let ranges = refs_to(&syntax, file, &text, &target, &pointer);
            if let Ok(mut found) = found.lock() {
                found.extend(ranges.into_iter().map(|r| Location::file(file.to_path_buf(), r)));
            }
        });
        let mut found = found.into_inner().unwrap_or_default();
        found.sort_by(|a, b| (&a.path, a.range.start).cmp(&(&b.path, b.range.start)));
        Ok(found)
    })
    .await
    .unwrap_or_default()
}

/// Job names where a value names jobs (`needs`; GitLab CI's `extends`, `dependencies` and
/// `!reference [`): the jobs other than the one holding `pos` and the ones already listed.
/// GitLab's hidden jobs (`.rust`) only where a template goes: `extends` and `!reference`.
pub(crate) async fn completion(host: &Host, window: &str, doc: DocId, pos: Pos) -> Vec<CompletionItem> {
    let Ok(project) = host.project(window) else { return Vec::new() };
    let syntax = host.syntax();
    blocking(move || {
        let snap = project.documents.text_snapshot(doc)?;
        let path = project.documents.identity(doc)?.0;
        let Some(dialect) = dialect(&path, &snap.text).filter(|_| !snap.large && snap.language.as_str() == "yaml")
        else {
            return Ok(Vec::new());
        };
        if dialect == YamlDialect::Compose {
            return Ok(compose_completion(&syntax, &snap.language, &snap.text, pos));
        }
        let Some((word, on_line, key)) = entry_word(&snap.text, pos, job_keys(dialect)) else { return Ok(Vec::new()) };
        let templates = dialect == YamlDialect::GithubWorkflow || matches!(key, "extends" | "!reference");
        // The line being typed (`needs: [build, `) can break the tree around it: index the
        // jobs without it, and take the entries already on it from its text.
        let without: String = snap
            .text
            .split('\n')
            .enumerate()
            .map(|(n, l)| if n == pos.line as usize { "" } else { l })
            .collect::<Vec<_>>()
            .join("\n");
        let names =
            syntax.with_parsed(&snap.language, &without, &|| false, |t| t.yaml_names(dialect)).unwrap_or_default();
        let jobs = &names.declarations;
        let own = jobs.iter().rposition(|j| j.range.start.line <= pos.line);
        let (from, to) = match own {
            Some(i) => (jobs[i].range.start, jobs.get(i + 1).map_or(Pos::new(u32::MAX, 0), |j| j.range.start)),
            None => (Pos::default(), Pos::default()),
        };
        let listed = |id: &str| {
            on_line.iter().any(|l| l == id)
                || names.references.iter().any(|r| r.name == id && r.range.start >= from && r.range.start < to)
        };
        let mut seen = std::collections::HashSet::new();
        Ok(jobs
            .iter()
            .enumerate()
            .filter(|(i, j)| Some(*i) != own && (templates || !j.name.starts_with('.')))
            .filter(|(_, j)| !listed(&j.name) && seen.insert(j.name.clone()))
            .map(|(_, j)| name_item(&j.name, YamlNameKind::Job, word.range))
            .collect())
    })
    .await
    .unwrap_or_default()
}

/// The word being typed at `pos` when it is an entry of one of `keys`: after `key:`, inside
/// `key: [a, `, or on a `- ` item of a block list under `key:`; also the first entry of
/// `!reference [`. Its range ends at `pos`; with it, the entries before it on its line and
/// the key.
fn entry_word<'k>(text: &str, pos: Pos, keys: &[&'k str]) -> Option<(YamlName, Vec<String>, &'k str)> {
    let lines: Vec<&str> = text.split('\n').map(|l| l.trim_end_matches('\r')).collect();
    let line = *lines.get(pos.line as usize)?;
    let at = byte_of(line, pos.col)?;
    let head = &line[..at];
    let word =
        head.len() - head.trim_end_matches(|c: char| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | '/')).len();
    let before = &head[..at - word];
    let range = Range::new(Pos::new(pos.line, pos.col - utf16(&head[at - word..])), pos);
    let name = YamlName { kind: ide_language::YamlNameKind::Job, name: head[at - word..].to_owned(), range };
    let indent = |l: &str| l.len() - l.trim_start().len();
    let trimmed = before.trim_start();
    if keys.contains(&"extends") && trimmed.trim_end().ends_with("!reference [") {
        return Some((name, Vec::new(), "!reference"));
    }
    let key = |line: &str| keys.iter().copied().find(|k| line.strip_prefix(k).is_some_and(|r| r.starts_with(':')));
    if let Some(found) = key(trimmed) {
        let rest = trimmed[found.len() + 1..].trim_start();
        if rest.is_empty() {
            return Some((name, Vec::new(), found));
        }
        let entries = rest.strip_prefix('[')?.trim_end();
        if !entries.is_empty() && !entries.ends_with(',') {
            return None;
        }
        let entries = entries.split(',').map(|e| e.trim().trim_matches(['"', '\'']).to_owned());
        return Some((name, entries.filter(|e| !e.is_empty()).collect(), found));
    }
    if trimmed.trim_end() != "-" {
        return None;
    }
    // Up past the list's other items, blank lines and comments to the key that holds it.
    let item = indent(line);
    for above in lines[..pos.line as usize].iter().rev() {
        let content = above.trim_start();
        if content.is_empty() || content.starts_with('#') || (content.starts_with('-') && indent(above) == item) {
            continue;
        }
        let found = key(content).filter(|k| content.trim_end().len() == k.len() + 1)?;
        return (indent(above) <= item).then_some((name, Vec::new(), found));
    }
    None
}

/// Compose names where a service setting names them: a `depends_on`, `links`,
/// `volumes_from`, `networks`, `volumes`, `configs` or `secrets` entry, `extends.service`
/// and a `source:` of the last three. A service is not offered to itself.
fn compose_completion(
    syntax: &ide_language::Syntax,
    language: &ide_core::LanguageId,
    text: &str,
    pos: Pos,
) -> Vec<CompletionItem> {
    let Some(line) = text.split('\n').nth(pos.line as usize) else { return Vec::new() };
    let Some(at) = byte_of(line, pos.col) else { return Vec::new() };
    let head = &line[..at];
    let word = head.len() - head.trim_end_matches(|c: char| c.is_alphanumeric() || matches!(c, '-' | '_' | '.')).len();
    let start = Pos::new(pos.line, pos.col - utf16(&head[at - word..]));
    // An empty entry gets a stand-in value, an unclosed `[` its bracket, so the tree has the entry.
    let unclosed = head.matches('[').count() > head.matches(']').count() && !line[at..].contains(']');
    let stand_in = format!("{}{}", if word == 0 { "x" } else { "" }, if unclosed { "]" } else { "" });
    let offset = text.split('\n').take(pos.line as usize).map(|l| l.len() + 1).sum::<usize>() + at;
    let text = format!("{}{stand_in}{}", &text[..offset], &text[offset..]);
    let (steps, names) = syntax
        .with_parsed(language, &text, &|| false, |t| (t.yaml_key_steps(start), t.yaml_names(YamlDialect::Compose)))
        .unwrap_or_default();
    let Some(steps) = steps else { return Vec::new() };
    let keys: Vec<Option<&str>> = steps.iter().map(YamlKeyStep::key).collect();
    let (service, kind) = match keys.as_slice() {
        [Some("services"), Some(service), Some(setting), None] if *setting != "extends" => {
            (*service, YamlNameKind::of_compose_setting(setting))
        }
        [Some("services"), Some(service), Some("extends"), Some("service")] => (*service, Some(YamlNameKind::Service)),
        [
            Some("services"),
            Some(service),
            Some(setting @ ("volumes" | "configs" | "secrets")),
            None,
            Some("source"),
        ] => (*service, YamlNameKind::of_compose_setting(setting)),
        _ => return Vec::new(),
    };
    let Some(kind) = kind else { return Vec::new() };
    let mut seen = std::collections::HashSet::new();
    names
        .declarations
        .iter()
        .filter(|d| d.kind == kind && !(kind == YamlNameKind::Service && d.name == service))
        .filter(|d| seen.insert(d.name.clone()))
        .map(|d| name_item(&d.name, kind, Range::new(start, pos)))
        .collect()
}

fn name_item(id: &str, kind: YamlNameKind, replace: Range) -> CompletionItem {
    CompletionItem {
        label: id.to_owned(),
        label_detail: None,
        label_description: Some(kind.label().into()),
        detail: None,
        kind: Some(CompletionKind::Reference),
        documentation: None,
        sort_text: None,
        filter_text: None,
        preselect: false,
        deprecated: false,
        insert_text: id.to_owned(),
        is_snippet: false,
        replace_range: Some(replace),
        replace_range_tab: None,
        additional_edits: Vec::new(),
        commit_characters: Vec::new(),
        command: None,
        data: None,
        server: super::lsp::PLUGIN_SERVER,
    }
}

fn utf16(s: &str) -> u32 {
    s.encode_utf16().count() as u32
}

/// UTF-16 column → byte offset within one line.
fn byte_of(line: &str, col: u32) -> Option<usize> {
    let mut units = 0;
    for (byte, c) in line.char_indices() {
        if units == col {
            return Some(byte);
        }
        units += c.len_utf16() as u32;
    }
    (units == col).then_some(line.len())
}

/// The key path at `pos` in YAML document `doc` (`jobs.build.steps[0].uses`); none in
/// other languages and outside any key. Parses at most once per document version.
pub fn key_path(host: &Host, window: &str, doc: DocId, pos: Pos) -> IdeResult<Option<String>> {
    let project = host.project(window)?;
    let snap = project.documents.text_snapshot(doc)?;
    if snap.large || snap.language.as_str() != "yaml" {
        return Ok(None);
    }
    Ok(project
        .syntax
        .with_parsed(doc, &snap.language, snap.version, &snap.text, &|| false, |t| t.yaml_key_path(pos))
        .ok()
        .flatten())
}

/// The schemas yaml-language-server validates the document with (`all`: every schema it knows,
/// the document's first); `None` when the server does not serve it or is not running yet.
pub async fn schemas(host: &Host, window: &str, doc: DocId, all: bool) -> IdeResult<Option<Vec<YamlSchema>>> {
    let project = host.project(window)?;
    project.lsp.yaml_schemas(doc, all).await
}

/// A schema picked for one file in the status bar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SchemaChoice {
    /// What the file's name and content give (SchemaStore, Settings › JSON Schema Mappings).
    Automatic,
    /// Validated against nothing.
    NoSchema,
    Schema {
        name: String,
        uri: String,
    },
}

/// The workspace project holding `path`, else the window's project folder: the servers read the
/// settings of that project for the file.
fn owner(root: &Path, path: &Path) -> PathBuf {
    let members = ide_workspace::workspace::Workspace::load(root).ok().flatten().map(|w| w.projects);
    let member = members.into_iter().flatten().filter(|p| path.starts_with(p)).max_by_key(|p| p.components().count());
    member.unwrap_or_else(|| root.to_path_buf())
}

/// The project's own mappings with `choice` for `rel`; the user's apply on top when settings merge.
fn chosen_mappings(store: &ide_workspace::SettingsStore, rel: &str, choice: &SchemaChoice) -> Vec<JsonSchemaMapping> {
    with_choice(store.layer(ide_workspace::SettingsScope::Project).json_schemas, rel, choice)
}

/// The schema chosen for the file at `path` with [`choose_schema`]: a project mapping that names it.
pub fn chosen_schema(host: &Host, window: &str, path: &Path) -> Option<String> {
    let project = host.project(window).ok()?;
    let owner = owner(&project.root, path);
    let rel = project_relative(&owner, path)?;
    let member;
    let store = if owner == project.root {
        &project.settings
    } else {
        member = project.settings.for_project(&owner);
        &member
    };
    let mappings = store.layer(ide_workspace::SettingsScope::Project).json_schemas;
    mappings.into_iter().find(|m| m.files.iter().any(|f| f.trim() == rel)).map(|m| m.schema)
}

/// Stores the choice for the file at `path` as a JSON Schema mapping of the project holding it; the
/// servers get it with their settings.
pub fn choose_schema(host: &Arc<Host>, window: &str, path: &Path, choice: SchemaChoice) -> IdeResult<()> {
    let project = host.project(window)?;
    let owner = owner(&project.root, path);
    let rel =
        project_relative(&owner, path).ok_or_else(|| ide_core::IdeError::invalid("The file is outside the project"))?;
    if owner == project.root {
        let value = serde_json::to_string(&chosen_mappings(&project.settings, &rel, &choice))
            .map_err(|e| ide_core::IdeError::internal(e.to_string()))?;
        return super::project::settings_set(
            host,
            window,
            ide_workspace::SettingsScope::Project,
            "jsonSchemas".into(),
            value,
        )
        .map(drop);
    }
    let store = project.settings.for_project(&owner);
    let value = serde_json::to_value(chosen_mappings(&store, &rel, &choice))
        .map_err(|e| ide_core::IdeError::internal(e.to_string()))?;
    store.set(ide_workspace::SettingsScope::Project, "jsonSchemas", value)?;
    for open in host.projects().into_iter().filter(|p| p.root == owner || Arc::ptr_eq(p, &project)) {
        if open.root == owner {
            open.settings.reload();
        }
        let lsp = open.lsp.clone();
        host.runtime.spawn(async move { lsp.reconfigure().await });
    }
    host.window_sink(window).emit(ide_core::IdeEvent::SettingsChanged { key: "jsonSchemas".into() });
    Ok(())
}

fn project_relative(root: &Path, path: &Path) -> Option<String> {
    Some(path.strip_prefix(root).ok()?.to_string_lossy().replace('\\', "/"))
}

/// `mappings` with `rel` taken out of each (a mapping left without files goes) and put in the
/// mapping of the chosen schema.
fn with_choice(mappings: Vec<JsonSchemaMapping>, rel: &str, choice: &SchemaChoice) -> Vec<JsonSchemaMapping> {
    let mut out: Vec<JsonSchemaMapping> = mappings
        .into_iter()
        .filter_map(|mut m| {
            let before = m.files.len();
            m.files.retain(|f| f.trim() != rel);
            let emptied =
                m.files.len() < before && m.files.iter().all(|f| f.trim().is_empty() || f.trim().starts_with('!'));
            (!emptied).then_some(m)
        })
        .collect();
    let (name, uri) = match choice {
        SchemaChoice::Automatic => return out,
        SchemaChoice::NoSchema => ("No JSON Schema".to_owned(), NO_SCHEMA_URL.to_owned()),
        SchemaChoice::Schema { name, uri } => (name.clone(), uri.clone()),
    };
    match out.iter_mut().find(|m| m.schema.trim() == uri) {
        Some(m) => {
            m.files.retain(|f| f.trim().strip_prefix('!') != Some(rel));
            m.files.push(rel.to_owned());
        }
        None => out.push(JsonSchemaMapping { name, schema: uri, files: vec![rel.to_owned()] }),
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{
        SchemaChoice, chosen_mappings, compose_completion, dialect, entry_word, owner, read_linked, refs_to,
        with_choice,
    };
    use ide_core::settings::JsonSchemaMapping;
    use ide_core::{Pos, Range};
    use ide_language::YamlDialect;
    use std::path::Path;

    #[test]
    fn workflows_by_their_folder() {
        assert_eq!(dialect(Path::new("/r/.github/workflows/ci.yml"), ""), Some(YamlDialect::GithubWorkflow));
        assert_eq!(dialect(Path::new("/r/.github/workflows/ci.yaml"), ""), Some(YamlDialect::GithubWorkflow));
        assert_eq!(dialect(Path::new("/r/.github/actions/publish/action.yml"), ""), None);
        assert_eq!(dialect(Path::new("/r/.github/workflows/sub/ci.yml"), ""), None);
        assert_eq!(dialect(Path::new("/r/ci.yml"), ""), None);
        assert_eq!(dialect(Path::new("/r/.gitlab-ci.yml"), ""), Some(YamlDialect::GitlabCi));
        assert_eq!(dialect(Path::new("/r/deploy.gitlab-ci.yml"), ""), Some(YamlDialect::GitlabCi));
        assert_eq!(dialect(Path::new("/r/.gitlab/ci/lint.yml"), ""), Some(YamlDialect::GitlabCi));
        assert_eq!(dialect(Path::new("/r/.gitlab/issue_templates/bug.md"), ""), None);
        assert_eq!(dialect(Path::new("/r/docker-compose.yml"), ""), Some(YamlDialect::Compose));
        let stack = "services:\n  db:\n    image: postgres\n";
        assert_eq!(dialect(Path::new("/r/stack.yml"), stack), Some(YamlDialect::Compose));
        assert_eq!(dialect(Path::new("/r/pets.yaml"), "openapi: 3.1.0\n"), Some(YamlDialect::OpenApi));
        let fragment = "Pet:\n  properties:\n    owner:\n      $ref: '#/Owner'\n";
        assert_eq!(dialect(Path::new("/r/common.yaml"), fragment), Some(YamlDialect::OpenApi));
    }

    #[test]
    fn needs_entries_where_a_job_id_goes() {
        let word = |text: &str, line: u32, col: u32| {
            entry_word(text, Pos::new(line, col), &["needs"]).map(|(w, _, _)| (w.name, w.range))
        };
        let r = |line, from, to| Range::new(Pos::new(line, from), Pos::new(line, to));
        assert_eq!(word("    needs: bu", 0, 13), Some(("bu".into(), r(0, 11, 13))));
        assert_eq!(word("    needs: ", 0, 11), Some((String::new(), r(0, 11, 11))));
        assert_eq!(word("    needs: [build, te", 0, 21), Some(("te".into(), r(0, 19, 21))));
        assert_eq!(word("    needs: [", 0, 12), Some((String::new(), r(0, 12, 12))));
        let block = "    needs:\n      - build\n      # next\n      - t";
        assert_eq!(word(block, 3, 9), Some(("t".into(), r(3, 8, 9))));
        assert_eq!(word("    runs-on: ub", 0, 15), None);
        assert_eq!(word("    steps:\n      - u", 1, 9), None);
        assert_eq!(word("    needs: build x", 0, 18), None);
        let listed = entry_word("    needs: [build, 'test', ", Pos::new(0, 27), &["needs"]).unwrap().1;
        assert_eq!(listed, ["build", "test"]);
        let gitlab = ["extends", "needs", "dependencies"];
        let key = |text: &str, line: u32, col: u32| {
            entry_word(text, Pos::new(line, col), &gitlab).map(|(w, _, k)| (w.name, k))
        };
        assert_eq!(key("  extends: .ru", 0, 14), Some((".ru".into(), "extends")));
        assert_eq!(key("  dependencies:\n    - bu", 1, 8), Some(("bu".into(), "dependencies")));
        assert_eq!(key("    - !reference [bu", 0, 20), Some(("bu".into(), "!reference")));
        assert_eq!(key("  needs:\n    - job: bu", 1, 13), None, "a `job:` entry is not a bare item");
    }

    #[test]
    fn compose_names_where_a_setting_names_them() {
        let syntax = ide_language::Syntax::new();
        let yaml = ide_core::LanguageId::new("yaml");
        let base = "services:\n  web:\n    image: x\n  db:\n    image: y\nnetworks:\n  front:\nvolumes:\n  data:\n";
        let offered = |extra: &str, line: u32, col: u32| {
            let text = base.replacen("    image: x\n", &format!("    image: x\n{extra}"), 1);
            let items = compose_completion(&syntax, &yaml, &text, Pos::new(line, col));
            items.into_iter().map(|i| i.label).collect::<Vec<_>>()
        };
        assert_eq!(offered("    depends_on:\n      - \n", 4, 8), ["db"], "not the service itself");
        assert_eq!(offered("    depends_on:\n      - d\n", 4, 9), ["db"]);
        assert_eq!(offered("    networks: [\n", 3, 15), ["front"]);
        assert_eq!(offered("    volumes:\n      - source: \n", 4, 16), ["data"]);
        assert_eq!(offered("    extends:\n      service: \n", 4, 15), ["db"]);
        assert!(offered("    environment:\n      - \n", 4, 8).is_empty());
    }

    #[test]
    fn a_link_reads_only_a_regular_file_of_a_sane_size() {
        let dir = tempfile::tempdir().unwrap();
        let small = dir.path().join("common.yaml");
        std::fs::write(&small, "Pet: {}\n").unwrap();
        assert_eq!(read_linked(&small).as_deref(), Some("Pet: {}\n"));
        let big = dir.path().join("big.yaml");
        std::fs::File::create(&big).unwrap().set_len(super::MAX_LINKED_BYTES + 1).unwrap();
        assert_eq!(read_linked(&big), None);
        assert_eq!(read_linked(dir.path()), None);
        assert_eq!(read_linked(Path::new("/dev/zero")), None);
    }

    #[test]
    fn a_choice_stays_in_the_project_and_the_inherited_mappings_still_apply() {
        let config = tempfile::tempdir().unwrap();
        std::fs::write(
            config.path().join("settings.toml"),
            "[[jsonSchemas]]\nname = \"Deploy\"\nschema = \"deploy.json\"\nfiles = [\"deploy/*.yaml\"]\n",
        )
        .unwrap();
        let project = tempfile::tempdir().unwrap();
        let store = ide_workspace::SettingsStore::load(config.path(), Some(project.path()));
        let choice = SchemaChoice::Schema { name: "CI".into(), uri: "ci.json".into() };
        let own = chosen_mappings(&store, "ci.yml", &choice);
        assert_eq!(own.iter().map(|m| m.files.clone()).collect::<Vec<_>>(), [["ci.yml"]]);
        store.set(ide_workspace::SettingsScope::Project, "jsonSchemas", serde_json::to_value(&own).unwrap()).unwrap();
        let files = |s: Vec<JsonSchemaMapping>| s.into_iter().flat_map(|m| m.files).collect::<Vec<_>>();
        assert_eq!(files(store.layer(ide_workspace::SettingsScope::Project).json_schemas), ["ci.yml"]);
        assert_eq!(files(store.effective().json_schemas), ["deploy/*.yaml", "ci.yml"]);
    }

    #[test]
    fn a_file_belongs_to_the_deepest_workspace_project_holding_it() {
        let dir = tempfile::tempdir().unwrap();
        let base = dunce::canonicalize(dir.path()).unwrap();
        let (app, api) = (base.join("app"), base.join("api"));
        std::fs::create_dir_all(&api).unwrap();
        std::fs::create_dir_all(app.join("svc")).unwrap();
        ide_workspace::workspace::Workspace::attach(&app, "w", vec![app.clone(), api.clone(), app.join("svc")])
            .unwrap();
        assert_eq!(owner(&app, &api.join("config.yaml")), api);
        assert_eq!(owner(&app, &app.join("svc/config.yaml")), app.join("svc"));
        assert_eq!(owner(&app, &app.join("ci.yml")), app);
    }

    #[test]
    fn refs_to_a_component_from_another_file() {
        let syntax = ide_language::Syntax::new();
        let text = "Pet:\n  $ref: ./openapi.yaml#/components/schemas/Pet\nDog:\n  $ref: openapi.yaml#/components/schemas/Dog\nOwn:\n  $ref: '#/Pet'\n";
        let (file, target) = (Path::new("/r/api/common.yaml"), Path::new("/r/api/openapi.yaml"));
        let lines =
            |pointer| refs_to(&syntax, file, text, target, pointer).iter().map(|r| r.start.line).collect::<Vec<_>>();
        assert_eq!(lines("/components/schemas/Pet"), [1]);
        assert_eq!(lines("/components/schemas/Dog"), [3]);
        assert!(refs_to(&syntax, file, text, Path::new("/r/other.yaml"), "/components/schemas/Pet").is_empty());
    }

    #[test]
    fn a_chosen_schema_lifts_the_exclusion_of_the_file_from_its_mapping() {
        let mapping = |files: &[&str]| JsonSchemaMapping {
            name: "Mine".into(),
            schema: "schemas/app.json".into(),
            files: files.iter().map(|f| (*f).to_owned()).collect(),
        };
        let mine = SchemaChoice::Schema { name: "Mine".into(), uri: "schemas/app.json".into() };
        let picked = with_choice(vec![mapping(&["*.yml", "!ci.yml"])], "ci.yml", &mine);
        assert_eq!(picked, [mapping(&["*.yml", "ci.yml"])]);
    }

    #[test]
    fn a_chosen_schema_moves_the_file_between_mappings() {
        let mapping = |name: &str, schema: &str, files: &[&str]| JsonSchemaMapping {
            name: name.into(),
            schema: schema.into(),
            files: files.iter().map(|f| (*f).to_owned()).collect(),
        };
        let user = mapping("Mine", "schemas/app.json", &["config/*.yaml", "ci.yml"]);
        let none = with_choice(vec![user.clone()], "ci.yml", &SchemaChoice::NoSchema);
        assert_eq!(
            none,
            [
                mapping("Mine", "schemas/app.json", &["config/*.yaml"]),
                mapping("No JSON Schema", super::NO_SCHEMA_URL, &["ci.yml"])
            ]
        );
        let workflow = SchemaChoice::Schema {
            name: "GitHub Workflow".into(),
            uri: "https://json.schemastore.org/github-workflow.json".into(),
        };
        let picked = with_choice(none, "ci.yml", &workflow);
        assert_eq!(
            picked,
            [
                mapping("Mine", "schemas/app.json", &["config/*.yaml"]),
                mapping("GitHub Workflow", "https://json.schemastore.org/github-workflow.json", &["ci.yml"]),
            ]
        );
        let other = with_choice(picked.clone(), "release.yml", &workflow);
        assert_eq!(other[1].files, ["ci.yml", "release.yml"]);
        assert_eq!(
            with_choice(picked, "ci.yml", &SchemaChoice::Automatic),
            [mapping("Mine", "schemas/app.json", &["config/*.yaml"])]
        );
    }
}
