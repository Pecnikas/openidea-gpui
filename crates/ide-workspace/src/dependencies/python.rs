//! Python requirements in requirements files, `pyproject.toml` and `Pipfile`. Whether one is
//! satisfied is up to the interpreter (`ide-sdk`): markers and PEP 440 depend on it.
use super::{DependencyUpdate, ManifestDependency};
use std::path::Path;
use toml_edit::{Document, Item};

/// `requirements.txt`, `requirements-dev.txt`, `dev-requirements.txt`.
pub fn is_requirements_file(name: &str) -> bool {
    name.strip_suffix(".txt").is_some_and(|stem| {
        stem.match_indices("requirements").any(|(at, _)| at == 0 || stem[..at].ends_with(['-', '_', '.']))
    })
}

/// A `.txt` in a `requirements` folder (`requirements/base.txt`) that isn't a constraints file.
fn in_requirements_folder(path: &Path) -> bool {
    path.parent().and_then(Path::file_name).is_some_and(|dir| dir == "requirements")
        && path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_suffix(".txt"))
            .is_some_and(|stem| !stem.is_empty() && !stem.contains("constraints"))
}

/// Whether the file at `path` lists pip requirements by its name or folder. The folder of the project or
/// workspace member that has it, `root`, is not a `requirements` folder.
pub fn is_requirements_path(path: &Path, root: Option<&Path>) -> bool {
    path.file_name().and_then(|n| n.to_str()).is_some_and(is_requirements_file)
        || path.parent() != root && in_requirements_folder(path)
}

/// Whether every line can be pip's: a `requirements` folder may hold specifications in prose instead.
fn reads_as_requirements(text: &str) -> bool {
    logical_lines(text).iter().all(|(line, _)| {
        let line = strip_comment(line).trim_start();
        if let Some(option) = line.strip_prefix('-') {
            return option.strip_prefix('-').unwrap_or(option).starts_with(|c: char| c.is_ascii_alphabetic());
        }
        // `--hash` and other options of the requirement, not a dash in a sentence.
        let options = line.match_indices(" --").find(|(at, _)| line[at + 3..].starts_with(|c: char| c.is_alphabetic()));
        let requirement = options.map_or(line, |(at, _)| &line[..at]);
        if named(requirement).is_none() {
            // Nothing, or an environment variable, an archive, a path or a URL.
            return line.is_empty()
                || requirement.starts_with("${")
                || requirement.contains(['/', '\\'])
                || ARCHIVES.iter().any(|ext| requirement.to_ascii_lowercase().ends_with(ext));
        }
        let rest = requirement.trim_start_matches(|c: char| c.is_ascii_alphanumeric() || "-_.".contains(c));
        let rest = rest.trim_start();
        rest.is_empty() || rest.starts_with(['[', '(', '@', ';', '<', '>', '=', '!', '~'])
    })
}

/// The requirements of a manifest, by file name; `requirement` is the PEP 508 string
/// and `from..to` its UTF-16 span.
pub fn requirements(file_name: &str, text: &str) -> Vec<ManifestDependency> {
    if file_name == "pyproject.toml" {
        pyproject(text)
    } else if file_name == "Pipfile" {
        pipfile(text)
    } else if is_requirements_file(file_name) {
        requirements_txt(text)
    } else {
        Vec::new()
    }
}

/// [`requirements`] of the manifest at `path` in the project or workspace member at `root`; a file known only by
/// its `requirements` folder counts when it does not hold prose.
pub fn requirements_of(path: &Path, root: Option<&Path>, text: &str) -> Vec<ManifestDependency> {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    if !is_requirements_file(name) && is_requirements_path(path, root) && reads_as_requirements(text) {
        return requirements_txt(text);
    }
    requirements(name, text)
}

const ARCHIVES: [&str; 11] =
    [".whl", ".zip", ".tar", ".tar.gz", ".tgz", ".tar.bz2", ".tbz", ".tar.xz", ".txz", ".tar.lz", ".tlz"];

/// The distribution name a requirement starts with, if it names one (not a URL, path or archive).
fn named(requirement: &str) -> Option<ManifestDependency> {
    let end = requirement
        .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')))
        .unwrap_or(requirement.len());
    let name = requirement[..end].trim_end_matches(['.', '-', '_']);
    let rest = requirement[end..].trim_start();
    if name.is_empty()
        || !name.as_bytes()[0].is_ascii_alphanumeric()
        || rest.starts_with([':', '/', '\\'])
        || !rest.starts_with('@') && ARCHIVES.iter().any(|ext| requirement.to_ascii_lowercase().ends_with(ext))
        || requirement.contains("://") && !rest.starts_with(['@', '['])
    {
        return None;
    }
    Some(ManifestDependency { package: name.to_owned(), requirement: requirement.to_owned(), from: 0, to: 0 })
}

/// Whether the packages can come from another index than pypi.org, where nobody has to know of them.
pub fn has_own_index(path: &Path, text: &str) -> bool {
    if path.file_name().is_none_or(|name| name != "pyproject.toml") {
        let options = ["--index-url", "--extra-index-url", "--find-links", "-i", "-f", "--no-index"];
        return text.lines().any(|line| {
            let mut words = line.trim_start().split(['=', ' ', '\t']);
            words.next().is_some_and(|option| options.contains(&option))
                && words.find(|word| !word.is_empty()).is_none_or(|url| !url.starts_with("https://pypi.org/"))
        });
    }
    let Ok(doc) = text.parse::<Document<String>>() else { return false };
    let tool = |name: &str, key: &str| doc.get("tool").and_then(|t| t.get(name)).is_some_and(|t| t.get(key).is_some());
    tool("uv", "index")
        || tool("uv", "index-url")
        || tool("uv", "extra-index-url")
        || tool("poetry", "source")
        || tool("pdm", "source")
}

/// The version in each requirement that names one release (`==1.2`) or a series of it (`~=1.2`), with its own span.
/// Empty for a file with hashes: they are of the versions it lists, and only the tool that wrote it can change both.
pub fn pinned(path: &Path, root: Option<&Path>, text: &str) -> Vec<ManifestDependency> {
    if text.contains("--hash") || has_own_index(path, text) {
        return Vec::new();
    }
    let units: Vec<u16> = text.encode_utf16().collect();
    let found = requirements_of(path, root, text).into_iter();
    found
        .filter_map(|d| {
            // Poetry's tables keep the name and the version apart.
            let written = String::from_utf16(units.get(d.from as usize..d.to as usize)?).ok()?;
            let clauses = written.split(';').next()?;
            // A comma between extras joins no versions.
            if clauses[clauses.find(']').unwrap_or(0)..].contains([',', '@', '"', '\'', '\\']) {
                return None;
            }
            let at = ["==", "~="].iter().find_map(|op| clauses.find(op))? + 2;
            let version = clauses[at..].trim_matches([' ', '\t', '=', ')']);
            let start = at + clauses[at..].find(version)?;
            let plain = version.split('.').all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()));
            let from = d.from + written[..start].encode_utf16().count() as u32;
            plain.then(|| ManifestDependency {
                package: d.package,
                requirement: format!("{}{version}", &clauses[at - 2..at]),
                from,
                to: from + version.len() as u32,
            })
        })
        .collect()
}

/// The newest release that `requirement`, one of [`pinned`], leaves out.
pub fn update(requirement: &str, latest: &str) -> Option<DependencyUpdate> {
    let numbers = |version: &str| version.split('.').map(|part| part.parse::<u64>().ok()).collect::<Option<Vec<_>>>();
    let version = requirement.get(2..)?;
    let (own, newest) = (numbers(version)?, numbers(latest)?);
    let at = |parts: &[u64], n: usize| parts.get(n).copied().unwrap_or(0);
    let compare = |len: usize| (0..len).map(|n| at(&newest, n).cmp(&at(&own, n))).find(|o| o.is_ne());
    let series = requirement.starts_with("~=");
    // `~=1.4.2` takes every 1.4, `~=1.4` every 1.
    let len = if series { own.len().checked_sub(1)? } else { own.len().max(newest.len()) };
    if compare(len) != Some(std::cmp::Ordering::Greater) {
        return None;
    }
    let replacement = if series {
        (0..own.len()).map(|n| at(&newest, n).to_string()).collect::<Vec<_>>().join(".")
    } else {
        latest.to_owned()
    };
    Some(DependencyUpdate { latest: latest.to_owned(), replacement })
}

/// UTF-16 offsets of byte offsets, going on from the last one: spans in the order of the file are one scan of it.
struct Utf16<'a> {
    text: &'a str,
    byte: usize,
    units: u32,
}

impl<'a> Utf16<'a> {
    fn new(text: &'a str) -> Self {
        Self { text, byte: 0, units: 0 }
    }

    fn at(&mut self, byte: usize) -> u32 {
        if byte < self.byte {
            (self.byte, self.units) = (0, 0);
        }
        self.units += self.text[self.byte..byte].encode_utf16().count() as u32;
        self.byte = byte;
        self.units
    }
}

/// pip's logical lines: a line ending in `\` continues on the next, except a comment line.
/// Each comes with the byte offset in `text` of every byte it keeps.
fn logical_lines(text: &str) -> Vec<(String, Vec<usize>)> {
    let mut out = Vec::new();
    let mut joined = String::new();
    let mut origin = Vec::new();
    let mut start = 0;
    for line in text.split_inclusive('\n') {
        let body = line.trim_end_matches(['\n', '\r']);
        let comment = body.trim_start().starts_with('#');
        let continued = body.ends_with('\\') && !comment;
        let kept = if continued { &body[..body.len() - 1] } else { body };
        joined.push_str(kept);
        origin.extend(start..start + kept.len());
        start += line.len();
        if !continued {
            out.push((std::mem::take(&mut joined), std::mem::take(&mut origin)));
        }
    }
    if !joined.is_empty() {
        out.push((joined, origin));
    }
    out
}

/// The line without its comment: `#` at the start or after whitespace.
fn strip_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    let cut = (0..bytes.len())
        .find(|&i| bytes[i] == b'#' && (i == 0 || bytes[i - 1].is_ascii_whitespace()))
        .unwrap_or(line.len());
    line[..cut].trim_end()
}

fn requirements_txt(text: &str) -> Vec<ManifestDependency> {
    let mut utf16 = Utf16::new(text);
    let mut out = Vec::new();
    let mut start = 0;
    for line in text.split_inclusive('\n') {
        let line_start = start;
        start += line.len();
        let body = line.trim_end_matches(['\n', '\r']);
        // A comment starts the line or follows whitespace; per-requirement options (`--hash`) follow ` -`.
        let cut = [" #", "\t#", " --", "\t--", " \\"].iter().filter_map(|m| body.find(m)).min().unwrap_or(body.len());
        let content = body[..cut].trim_end();
        let lead = content.len() - content.trim_start().len();
        let requirement = content.trim_start();
        if requirement.is_empty() || requirement.starts_with(['#', '-']) || is_continuation(text, line_start) {
            continue;
        }
        if let Some(mut dep) = named(requirement) {
            dep.from = utf16.at(line_start + lead);
            dep.to = utf16.at(line_start + lead + requirement.len());
            out.push(dep);
        }
    }
    out
}

/// The previous physical line ends with `\`: this one continues it (its options). A blank line ends it, as in pip.
fn is_continuation(text: &str, line_start: usize) -> bool {
    let before = &text[..line_start];
    let before = before.strip_suffix('\n').unwrap_or(before);
    before.strip_suffix('\r').unwrap_or(before).ends_with('\\')
}

fn pyproject(text: &str) -> Vec<ManifestDependency> {
    let mut utf16 = Utf16::new(text);
    let Ok(doc) = text.parse::<Document<String>>() else { return Vec::new() };
    let mut arrays = Vec::new();
    let project = doc.get("project").and_then(Item::as_table_like);
    let mut out = match project.and_then(|p| p.get("dependencies")) {
        Some(_) => Vec::new(),
        None => poetry(&doc, text),
    };
    if let Some(project) = project {
        arrays.extend(project.get("dependencies"));
        if let Some(extras) = project.get("optional-dependencies").and_then(Item::as_table_like) {
            arrays.extend(extras.iter().map(|(_, item)| item));
        }
    }
    // PEP 735 groups; `{ include-group = "…" }` entries aren't strings and are skipped.
    if let Some(groups) = doc.get("dependency-groups").and_then(Item::as_table_like) {
        arrays.extend(groups.iter().map(|(_, item)| item));
    }
    for value in arrays.into_iter().filter_map(Item::as_array).flat_map(|a| a.iter()) {
        let (Some(requirement), Some(span)) = (value.as_str(), value.span()) else { continue };
        let Some(raw) = text.get(span.clone()) else { continue };
        let delimiter = if raw.starts_with("\"\"\"") || raw.starts_with("'''") { 3 } else { 1 };
        if let Some(mut dep) = named(requirement.trim()) {
            dep.from = utf16.at(span.start + delimiter);
            dep.to = utf16.at(span.end - delimiter);
            out.push(dep);
        }
    }
    out.sort_unstable_by_key(|d| d.from);
    out
}

/// The dependency tables of Poetry, for a project that does not declare its own in `[project]`: `dependencies`,
/// `dev-dependencies` and the groups that aren't optional. The span is the package name, as in a [`pipfile`].
fn poetry(doc: &Document<String>, text: &str) -> Vec<ManifestDependency> {
    let mut utf16 = Utf16::new(text);
    let Some(poetry) = doc.get("tool").and_then(|t| t.get("poetry")).and_then(Item::as_table_like) else {
        return Vec::new();
    };
    let mut tables: Vec<&Item> = ["dependencies", "dev-dependencies"].iter().filter_map(|t| poetry.get(t)).collect();
    if let Some(groups) = poetry.get("group").and_then(Item::as_table_like) {
        let required = |group: &&Item| group.get("optional").and_then(Item::as_bool) != Some(true);
        tables.extend(groups.iter().map(|(_, group)| group).filter(required).filter_map(|g| g.get("dependencies")));
    }
    let mut out: Vec<ManifestDependency> = Vec::new();
    for table in tables.into_iter().filter_map(Item::as_table_like) {
        for (name, item) in table.iter().filter(|(name, _)| *name != "python") {
            let version = match item.as_str() {
                Some(version) => version,
                None => {
                    // From git, a path or another index, or not for every environment: not known to be needed here.
                    let Some(entry) = item.as_table_like() else { continue };
                    if entry.iter().any(|(key, _)| !matches!(key, "version" | "extras" | "allow-prereleases")) {
                        continue;
                    }
                    let Some(version) = entry.get("version").and_then(Item::as_str) else { continue };
                    version
                }
            };
            let Some(constraint) = poetry_constraint(version) else { continue };
            let Some(span) = table.get_key_value(name).and_then(|(key, _)| key.span()) else { continue };
            if let Some(mut dep) = named(&format!("{name}{constraint}"))
                && !out.iter().any(|d| d.package.eq_ignore_ascii_case(&dep.package))
            {
                dep.from = utf16.at(span.start);
                dep.to = utf16.at(span.end);
                out.push(dep);
            }
        }
    }
    out
}

/// A version constraint of Poetry as a PEP 440 specifier: `^1.2` is `>=1.2,<2.0`, `~1.2.3` is `>=1.2.3,<1.3.0`,
/// `1.2.*` is `==1.2.*` and `*` is nothing. `None` for one PEP 440 can't say (`||`) or that isn't understood.
fn poetry_constraint(constraint: &str) -> Option<String> {
    let constraint = constraint.trim();
    if constraint == "*" {
        return Some(String::new());
    }
    let clause = |clause: &str| {
        let clause = clause.trim();
        let version = clause.trim_start_matches(['^', '~', '<', '>', '=', '!']);
        let operator = &clause[..clause.len() - version.len()];
        let version = version.trim();
        let plain = version.starts_with(|c: char| c.is_ascii_digit())
            && version.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '*' | '+' | '-'));
        if !plain {
            return None;
        }
        match operator {
            "" => Some(format!("=={version}")),
            "~=" | "==" | "!=" | "<=" | ">=" | "<" | ">" | "===" => Some(format!("{operator}{version}")),
            "^" | "~" => {
                let parts: Vec<u64> = version.split('.').map(|part| part.parse().ok()).collect::<Option<_>>()?;
                // The first part a compatible release may not raise.
                let fixed = match operator {
                    "^" => parts.iter().position(|part| *part != 0).unwrap_or(parts.len() - 1),
                    _ => 1.min(parts.len() - 1),
                };
                let upper = parts.iter().enumerate().map(|(i, part)| match i.cmp(&fixed) {
                    std::cmp::Ordering::Less => part.to_string(),
                    std::cmp::Ordering::Equal => (part + 1).to_string(),
                    std::cmp::Ordering::Greater => "0".to_owned(),
                });
                Some(format!(">={version},<{}", upper.collect::<Vec<_>>().join(".")))
            }
            _ => None,
        }
    };
    let clauses: Vec<String> = constraint.split(',').map(clause).collect::<Option<_>>()?;
    Some(clauses.join(","))
}

/// `[packages]` and `[dev-packages]` entries with a version (`"*"` or a specifier); the span is the
/// package name. Entries from git, a path or an index are not named requirements and are skipped.
fn pipfile(text: &str) -> Vec<ManifestDependency> {
    let mut utf16 = Utf16::new(text);
    let Ok(doc) = text.parse::<Document<String>>() else { return Vec::new() };
    let mut out = Vec::new();
    for section in ["packages", "dev-packages"] {
        let Some(table) = doc.get(section).and_then(Item::as_table_like) else { continue };
        for (name, item) in table.iter() {
            let version = match item.as_str() {
                Some(version) => version,
                None => {
                    let Some(entry) = item.as_table_like() else { continue };
                    if entry.iter().any(|(key, _)| !matches!(key, "version" | "extras")) {
                        continue;
                    }
                    let Some(version) = entry.get("version").and_then(Item::as_str) else { continue };
                    version
                }
            };
            let version = version.trim();
            let requirement = match version {
                "*" => name.to_owned(),
                v if v.starts_with(['<', '>', '=', '!', '~']) => format!("{name}{v}"),
                _ => continue,
            };
            let Some(span) = table.get_key_value(name).and_then(|(key, _)| key.span()) else { continue };
            if let Some(mut dep) = named(&requirement) {
                dep.from = utf16.at(span.start);
                dep.to = utf16.at(span.end);
                out.push(dep);
            }
        }
    }
    out.sort_unstable_by_key(|d| d.from);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(deps: &[ManifestDependency], text: &str) -> Vec<(String, String)> {
        let units: Vec<u16> = text.encode_utf16().collect();
        deps.iter()
            .map(|d| {
                let span = String::from_utf16(&units[d.from as usize..d.to as usize]).unwrap();
                assert_eq!(span, d.requirement, "span matches the requirement");
                (d.package.clone(), d.requirement.clone())
            })
            .collect()
    }

    #[test]
    fn poetry_dependencies_are_read_where_the_project_declares_none() {
        let text = "[tool.poetry]\nname = \"x\"\n[tool.poetry.dependencies]\npython = \"^3.9\"\nrequests = \"^2.31\"\nfastapi = { version = \"~0.110.1\", extras = [\"all\"] }\nlocal = { path = \"../local\" }\nold = { version = \"1\", python = \"<3.8\" }\nany = \"*\"\neither = \"1 || 2\"\n[tool.poetry.group.dev.dependencies]\npytest = \"8.*\"\n[tool.poetry.group.docs]\noptional = true\n[tool.poetry.group.docs.dependencies]\nsphinx = \"7\"\n";
        let found = requirements("pyproject.toml", text);
        let shown: Vec<&str> = found.iter().map(|d| d.requirement.as_str()).collect();
        assert_eq!(shown, ["requests>=2.31,<3.0", "fastapi>=0.110.1,<0.111.0", "any", "pytest==8.*"]);
        assert!(found.iter().all(|d| text[d.from as usize..d.to as usize] == d.package));
        let own = format!("[project]\ndependencies = [\"httpx\"]\n{text}");
        assert_eq!(requirements("pyproject.toml", &own).len(), 1);
    }

    #[test]
    fn poetry_constraints_are_pep_440_specifiers() {
        for (constraint, expected) in [
            ("^1.2.3", Some(">=1.2.3,<2.0.0")),
            ("^0.2.3", Some(">=0.2.3,<0.3.0")),
            ("^0.0.3", Some(">=0.0.3,<0.0.4")),
            ("^0", Some(">=0,<1")),
            ("~1", Some(">=1,<2")),
            ("~1.2", Some(">=1.2,<1.3")),
            (">=1.2, <2", Some(">=1.2,<2")),
            ("~=1.4", Some("~=1.4")),
            ("1.2.3", Some("==1.2.3")),
            ("^1.2b1", None),
            ("latest", None),
        ] {
            assert_eq!(poetry_constraint(constraint).as_deref(), expected, "{constraint}");
        }
    }

    #[test]
    fn pinned_versions_have_their_own_span() {
        let versions = |path: &str, text: &str| {
            let units: Vec<u16> = text.encode_utf16().collect();
            let found = pinned(Path::new(path), None, text).into_iter();
            found
                .map(|d| {
                    let written = String::from_utf16(&units[d.from as usize..d.to as usize]).unwrap();
                    assert!(d.requirement.ends_with(&written), "{d:?}: {written}");
                    format!("{} {}", d.package, d.requirement)
                })
                .collect::<Vec<_>>()
        };
        let text = "# список 😀\r\nflask==3.0.0\r\nuvicorn[standard,x] ~= 0.32  # c\r\ntomli==2.0 ; python_version < '3.11'\r\na>=1\r\nb==1.*\r\nc==1,<2\r\nd\r\n";
        assert_eq!(versions("requirements.txt", text), ["flask ==3.0.0", "uvicorn ~=0.32", "tomli ==2.0"]);
        assert!(versions("requirements.txt", "--extra-index-url https://a.b/simple\nflask==3.0\n").is_empty());
        assert_eq!(versions("requirements.txt", "-i https://pypi.org/simple\nflask==3.0\n").len(), 1);
        let own = "[project]\ndependencies = [\"a==1.0\"]\n[[tool.uv.index]]\nurl = \"https://a.b/simple\"\n";
        assert!(versions("pyproject.toml", own).is_empty());
        assert!(versions("requirements.txt", "flask==3.0 --hash=sha256:a\n").is_empty());
        let text =
            "[project]\ndependencies = [\"flask==3.0.0\", \"b>1\"]\n[dependency-groups]\ndev = ['ruff==0.8.0']\n";
        assert_eq!(versions("pyproject.toml", text)[0], "flask ==3.0.0");
        assert!(versions("pyproject.toml", "[tool.poetry.dependencies]\nflask = \"3.0\"\n").is_empty());
    }

    #[test]
    fn a_newer_release_keeps_the_form_of_the_requirement() {
        for (requirement, latest, expected) in [
            ("==3.0.0", "3.1.0", Some("3.1.0")),
            ("==3.0", "3.0.0", None),
            ("==3.10", "3.9", None),
            ("~=0.32", "1.0.2", Some("1.0")),
            ("~=0.32", "0.40.0", None),
            ("~=1.4.2", "1.5.0", Some("1.5.0")),
            ("==1.0", "2.0rc1", None),
            ("==1.0", "", None),
        ] {
            assert_eq!(
                update(requirement, latest).map(|u| u.replacement).as_deref(),
                expected,
                "{requirement} {latest}"
            );
        }
    }

    #[test]
    fn requirements_txt_keeps_named_requirements_only() {
        let text = "# 中文 😀 comment\n\
            Django>=4.2,<5 # web\n\
            typing_extensions\n\
            requests[socks]==2.31.0 ; python_version >= \"3.8\"\n\
            -r base.txt\n\
            --index-url https://pypi.org/simple\n\
            -e ./local\n\
            ./pkg\n\
            /abs/path\n\
            https://example.com/x.tar.gz\n\
            foo-1.0-py3-none-any.whl\n\
            pkg @ https://example.com/pkg.zip\n\
            numpy==1.26.4 \\\n    --hash=sha256:abc \\\n    --hash=sha256:def\n\
            \n   \n\
            black --config-settings=x=y\n";
        let deps = requirements("requirements.txt", text);
        assert_eq!(
            names(&deps, text),
            [
                ("Django", "Django>=4.2,<5"),
                ("typing_extensions", "typing_extensions"),
                ("requests", "requests[socks]==2.31.0 ; python_version >= \"3.8\""),
                ("pkg", "pkg @ https://example.com/pkg.zip"),
                ("numpy", "numpy==1.26.4"),
                ("black", "black"),
            ]
            .map(|(a, b)| (a.to_owned(), b.to_owned()))
        );
    }

    #[test]
    fn requirements_files_by_name() {
        for path in [
            "/p/requirements.txt",
            "/p/requirements-dev.txt",
            "/p/dev-requirements.txt",
            "/p/test_requirements.txt",
            "/p/requirements/base.txt",
            "/p/requirements/dev-requirements.txt",
        ] {
            assert_eq!(requirements_of(Path::new(path), None, "django\n").len(), 1, "{path}");
        }
        for path in [
            "/p/constraints.txt",
            "/p/myrequirements.txt",
            "/p/dev-requirements.in",
            "/p/requirements/constraints.txt",
            "/p/requirements/base.in",
            "/p/requirements/old/base.txt",
            "/p/dev-requirements/base.txt",
        ] {
            assert!(requirements_of(Path::new(path), None, "django\n").is_empty(), "{path}");
        }
        let own = Path::new("/w/requirements");
        assert!(requirements_of(&own.join("notes.txt"), Some(own), "django\n").is_empty(), "the project's own folder");
        assert!(requirements_of(Path::new("/p/notes.txt"), None, "django\n").is_empty());
    }

    #[test]
    fn prose_in_a_requirements_folder_is_no_manifest() {
        let count = |text: &str| requirements_of(Path::new("/p/requirements/login.txt"), None, text).len();
        for prose in [
            "Overview\n\nThe user signs in with an email.\n",
            "Security\n--------\n",
            "Overview\n- sign in\n",
            "Overview:\nSecurity\n",
            "Overview\n* sign in\n",
            "Login - user signs in\nLogout -- user signs out\n",
            "Overview\n\u{6982}\u{8ff0}\n",
        ] {
            assert_eq!(count(prose), 0, "{prose}");
        }
        let text = "# Base\n-r common.txt\n--no-binary :all:\n-e .\n./libs/own\nown-1.0.tar.gz\n${OWN_PACKAGE}\n\
            git+https://example.com/a.git#egg=a\n\
            django >= 5 ; python_version > '3.9'  # web\nuvicorn[standard]\nflask (>=3)\n\
            pip @ https://example.com/pip.whl\nattrs==25.1.0 \\\n    --hash=sha256:0\n";
        assert_eq!(count(text), 5);
        // A file called requirements needs no such proof.
        let named = requirements_of(Path::new("/p/requirements.txt"), None, "django\nnot a requirement\n");
        assert_eq!(named.len(), 2);
    }

    #[test]
    fn pyproject_project_extras_and_groups() {
        let text = r#"[build-system]
requires = ["setuptools"]

[project]
name = "demo"
dependencies = [
  "flask>=3",   # 注释
  'PyYAML',
  "local @ file:///tmp/x",
]

[project.optional-dependencies]
test = ["pytest>=8; python_version>='3.9'"]

[dependency-groups]
dev = ["ruff", { include-group = "test" }]

[tool.poetry.dependencies]
ignored = "^1"
"#;
        let deps = requirements("pyproject.toml", text);
        assert_eq!(
            names(&deps, text),
            [
                ("flask", "flask>=3"),
                ("PyYAML", "PyYAML"),
                ("local", "local @ file:///tmp/x"),
                ("pytest", "pytest>=8; python_version>='3.9'"),
                ("ruff", "ruff"),
            ]
            .map(|(a, b)| (a.to_owned(), b.to_owned()))
        );
        assert!(requirements("pyproject.toml", "[project\n").is_empty());
    }

    #[test]
    fn pipfile_packages_and_dev_packages() {
        let text = r#"[[source]]
url = "https://pypi.org/simple"

[packages]
requests = "*"
flask = ">=3"
rich = {version = "~=13.0", extras = ["jupyter"]}
local = {path = "."}
vcs = {git = "https://example.com/x.git"}
pinned = {version = "==1", markers = "sys_platform == 'win32'"}

[dev-packages]
pytest = "==8.0.0"
"#;
        let deps = requirements("Pipfile", text);
        let units: Vec<u16> = text.encode_utf16().collect();
        let found: Vec<(String, String, String)> = deps
            .iter()
            .map(|d| {
                let at = String::from_utf16(&units[d.from as usize..d.to as usize]).unwrap();
                (d.package.clone(), d.requirement.clone(), at)
            })
            .collect();
        let want =
            [("requests", "requests"), ("flask", "flask>=3"), ("rich", "rich~=13.0"), ("pytest", "pytest==8.0.0")];
        assert_eq!(found.len(), want.len(), "{found:?}");
        for ((package, requirement, at), (name, want)) in found.iter().zip(want) {
            assert_eq!((package.as_str(), requirement.as_str(), at.as_str()), (name, want, name));
        }
    }
}
