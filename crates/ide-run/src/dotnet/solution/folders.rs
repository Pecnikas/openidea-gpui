//! Solution folder edits on the text of a `.sln` or `.slnx`: the `dotnet` CLI can neither create an empty folder nor
//! rename one. Text in, text out; lines end with `\n`. Everything the edit doesn't concern stays as written.

use super::{Folder, MAX_DEPTH, SOLUTION_FOLDER, is_xml};
use ide_core::{IdeError, IdeResult};
use regex::{Captures, Regex};
use std::collections::BTreeMap;
use std::ops::Range;
use std::path::Path;
use std::sync::LazyLock;

/// Characters Visual Studio refuses in the name of a solution folder.
pub const INVALID_NAME_CHARS: &str = "/ ? : & \\ * \" < > | # %";

fn same_name(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// The names of the folders directly in `parent` (none: the solution's top level).
pub fn child_folders<'a>(folders: &'a [Folder], parent: &[String]) -> Vec<&'a str> {
    let mut names: Vec<&str> = Vec::new();
    for folder in folders.iter().filter(|f| f.path.len() > parent.len() && f.path.starts_with(parent)) {
        let name = folder.path[parent.len()].as_str();
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum NameProblem {
    Empty,
    Characters,
    Taken,
}

/// What is wrong with `name` for a folder among `siblings`.
pub fn name_problem(name: &str, siblings: &[&str]) -> Option<NameProblem> {
    if name.trim().is_empty() {
        return Some(NameProblem::Empty);
    }
    if name.contains(|c: char| c.is_control() || (c != ' ' && INVALID_NAME_CHARS.contains(c))) {
        return Some(NameProblem::Characters);
    }
    siblings.iter().any(|other| same_name(other, name)).then_some(NameProblem::Taken)
}

/// The subfolder of `path` that can't move up because its parent has another folder of that name.
pub fn move_up_conflict<'a>(folders: &'a [Folder], path: &[String]) -> Option<&'a str> {
    let (own, parent) = path.split_last()?;
    let siblings: Vec<&str> = child_folders(folders, parent).into_iter().filter(|name| name != own).collect();
    child_folders(folders, path).into_iter().find(|name| siblings.iter().any(|other| same_name(other, name)))
}

/// Adds the empty folder `name` to `parent` in the solution `file` with this `text`.
pub fn add_folder(file: &Path, text: &str, parent: &[String], name: &str) -> IdeResult<String> {
    if is_xml(file) { add_xml(text, &[parent, &[name.to_owned()]].concat()) } else { add_classic(text, parent, name) }
}

pub fn rename_folder(file: &Path, text: &str, path: &[String], name: &str) -> IdeResult<String> {
    let parent = &path[..path.len().saturating_sub(1)];
    if is_xml(file) {
        return rewrite_names(text, |own| {
            own.starts_with(path).then(|| [parent, &[name.to_owned()], &own[path.len()..]].concat())
        });
    }
    let sln = Classic::of(text);
    let mut lines: Vec<String> = sln.lines.iter().map(|l| (*l).to_owned()).collect();
    for guid in sln.guids(path)? {
        let start = sln.entries[&guid].lines.start;
        let renamed = HEAD.replace(&lines[start], |c: &Captures| folder_head(&c[1], name, &c[4])).into_owned();
        lines[start] = renamed;
    }
    Ok(lines.join("\n"))
}

/// Takes the folder out of the solution; its projects, subfolders and solution items go to its parent. The top level of
/// a solution has no solution items, so there they leave the solution.
pub fn remove_folder(file: &Path, text: &str, path: &[String]) -> IdeResult<String> {
    if is_xml(file) { remove_xml(text, path) } else { remove_classic(text, path) }
}

/// The one replacement that turns `before` into `after`, as bytes of `before`.
pub fn replacement<'a>(before: &str, after: &'a str) -> (Range<usize>, &'a str) {
    let same = |(a, b): &(char, char)| a == b;
    let from: usize = before.chars().zip(after.chars()).take_while(same).map(|(c, _)| c.len_utf8()).sum();
    let tail = before[from..].chars().rev().zip(after[from..].chars().rev());
    let end: usize = tail.take_while(same).map(|(c, _)| c.len_utf8()).sum();
    (from..before.len() - end, &after[from..after.len() - end])
}

fn missing() -> IdeError {
    IdeError::not_found("The solution folder is no longer in the solution")
}

// .sln

static HEAD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"Project\("\{([^}]+)\}"\)\s*=\s*"([^"]*)",\s*"([^"]*)",\s*"\{([^}]+)\}""#).expect("a valid pattern")
});
static NESTED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*\{([^}]+)\}\s*=\s*\{([^}]+)\}\s*$").expect("a valid pattern"));

fn folder_head(kind: &str, name: &str, guid: &str) -> String {
    format!(r#"Project("{{{kind}}}") = "{name}", "{name}", "{{{guid}}}""#)
}

struct Entry<'a> {
    folder: bool,
    name: String,
    /// From its `Project(` to its `EndProject`.
    lines: Range<usize>,
    /// The lines of its `SolutionItems` section, without the section's own.
    items: Vec<&'a str>,
    items_end: Option<usize>,
}

struct Classic<'a> {
    lines: Vec<&'a str>,
    /// By upper-case GUID.
    entries: BTreeMap<String, Entry<'a>>,
    parents: BTreeMap<String, String>,
    nested_end: Option<usize>,
}

impl<'a> Classic<'a> {
    fn of(text: &'a str) -> Self {
        #[derive(PartialEq)]
        enum Section {
            None,
            Items,
            Nested,
        }
        let mut sln = Self {
            lines: text.split('\n').collect(),
            entries: BTreeMap::new(),
            parents: BTreeMap::new(),
            nested_end: None,
        };
        let (mut current, mut section) = (None::<String>, Section::None);
        for (i, raw) in sln.lines.iter().copied().enumerate() {
            let line = raw.trim();
            let entry = current.as_ref().and_then(|guid| sln.entries.get_mut(guid));
            if let Some(head) = HEAD.captures(line).filter(|_| line.starts_with("Project(")) {
                let guid = head[4].to_uppercase();
                let folder = head[1].eq_ignore_ascii_case(SOLUTION_FOLDER);
                let entry =
                    Entry { folder, name: head[2].to_owned(), lines: i..i + 1, items: Vec::new(), items_end: None };
                sln.entries.insert(guid.clone(), entry);
                current = Some(guid);
            } else if line == "EndProject" {
                if let Some(entry) = entry {
                    entry.lines.end = i + 1;
                }
                current = None;
            } else if line.starts_with("ProjectSection(SolutionItems)") {
                section = Section::Items;
            } else if line == "EndProjectSection" {
                if let Some(entry) = entry.filter(|_| section == Section::Items) {
                    entry.items_end = Some(i);
                }
                section = Section::None;
            } else if line.starts_with("GlobalSection(NestedProjects)") {
                section = Section::Nested;
            } else if line == "EndGlobalSection" {
                if section == Section::Nested {
                    sln.nested_end = Some(i);
                }
                section = Section::None;
            } else if section == Section::Items {
                if let Some(entry) = entry {
                    entry.items.push(raw);
                }
            } else if section == Section::Nested
                && let Some(pair) = NESTED.captures(line)
            {
                sln.parents.insert(pair[1].to_uppercase(), pair[2].to_uppercase());
            }
        }
        sln
    }

    fn path_of(&self, guid: &str) -> Vec<&str> {
        let up = |at: &&str| self.parents.get(*at).map(String::as_str);
        let above = std::iter::successors(Some(guid), up).take(MAX_DEPTH);
        let mut names: Vec<&str> =
            above.map(|at| self.entries.get(at).map(|e| e.name.as_str()).unwrap_or_default()).collect();
        names.reverse();
        names
    }

    /// The folders at `path`; more than one when the file has two of the same name on one level.
    fn guids(&self, path: &[String]) -> IdeResult<Vec<String>> {
        let folders = self.entries.iter().filter(|(guid, e)| e.folder && self.path_of(guid) == path);
        let guids: Vec<String> = folders.map(|(guid, _)| guid.clone()).collect();
        if guids.is_empty() { Err(missing()) } else { Ok(guids) }
    }
}

/// An id no other entry has: made of the solution's text and the folder's place.
fn new_guid(text: &str, parent: &[String], name: &str) -> String {
    let mut hash = blake3::Hasher::new();
    hash.update(text.as_bytes());
    for part in parent.iter().map(String::as_str).chain([name]) {
        hash.update(b"\0").update(part.as_bytes());
    }
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&hash.finalize().as_bytes()[..16]);
    // Version 8 of RFC 9562: custom contents.
    bytes[6] = bytes[6] & 0x0f | 0x80;
    bytes[8] = bytes[8] & 0x3f | 0x80;
    let hex: String = bytes.iter().map(|b| format!("{b:02X}")).collect();
    format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..])
}

fn add_classic(text: &str, parent: &[String], name: &str) -> IdeResult<String> {
    let sln = Classic::of(text);
    let up = if parent.is_empty() { None } else { sln.guids(parent)?.into_iter().next() };
    let guid = new_guid(text, parent, name);
    let mut lines: Vec<String> = sln.lines.iter().map(|l| (*l).to_owned()).collect();
    // Before the empty line a final line break leaves.
    let end = lines.len() - usize::from(lines.last().is_some_and(String::is_empty));
    let line = |text: &str| sln.lines.iter().position(|l| l.trim() == text);
    let mut insert = |at: usize, new: Vec<String>| drop(lines.splice(at..at, new));
    // From the bottom up, so the line numbers above stay valid.
    if let Some(up) = up {
        let pair = format!("\t\t{{{guid}}} = {{{up}}}");
        let section = |pair| {
            vec!["\tGlobalSection(NestedProjects) = preSolution".to_owned(), pair, "\tEndGlobalSection".to_owned()]
        };
        match (sln.nested_end, line("EndGlobal")) {
            (Some(at), _) => insert(at, vec![pair]),
            (None, Some(at)) => insert(at, section(pair)),
            (None, None) => {
                insert(end, [vec!["Global".to_owned()], section(pair), vec!["EndGlobal".to_owned()]].concat())
            }
        }
    }
    let at = sln.entries.values().map(|e| e.lines.end).max().or_else(|| line("Global")).unwrap_or(end);
    insert(at, vec![folder_head(SOLUTION_FOLDER, name, &guid), "EndProject".to_owned()]);
    Ok(lines.join("\n"))
}

fn remove_classic(text: &str, path: &[String]) -> IdeResult<String> {
    let sln = Classic::of(text);
    let gone = sln.guids(path)?;
    let up = sln.parents.get(&gone[0]);
    let target = up.and_then(|up| sln.entries.get(up));
    let item_path = |line: &str| line.split('=').next().unwrap_or_default().trim().to_lowercase();
    let items: Vec<&str> = gone.iter().flat_map(|guid| sln.entries[guid].items.iter().copied()).collect();
    let mut out: Vec<String> = Vec::new();
    let mut nested = false;
    for (i, raw) in sln.lines.iter().enumerate() {
        let line = raw.trim();
        if gone.iter().any(|guid| sln.entries[guid].lines.contains(&i)) {
            continue;
        }
        if line.starts_with("GlobalSection(NestedProjects)") {
            nested = true;
        } else if line == "EndGlobalSection" {
            nested = false;
        }
        if let Some(pair) = NESTED.captures(line).filter(|_| nested) {
            let (child, parent) = (pair[1].to_uppercase(), pair[2].to_uppercase());
            if gone.contains(&child) {
                continue;
            }
            if gone.contains(&parent) {
                if let Some(above) = sln.parents.get(&parent) {
                    out.push(format!("\t\t{{{}}} = {{{above}}}", &pair[1]));
                }
                continue;
            }
        }
        if let Some(target) = target.filter(|_| !items.is_empty()) {
            if target.items_end == Some(i) {
                let has = |item: &str| target.items.iter().any(|own| item_path(own) == item_path(item));
                out.extend(items.iter().filter(|item| !has(item)).map(|item| (*item).to_owned()));
            } else if target.items_end.is_none() && i + 1 == target.lines.end {
                out.push("\tProjectSection(SolutionItems) = preProject".to_owned());
                out.extend(items.iter().map(|item| (*item).to_owned()));
                out.push("\tEndProjectSection".to_owned());
            }
        }
        out.push((*raw).to_owned());
    }
    Ok(out.join("\n"))
}

// .slnx

/// An element of the solution, its children by index.
#[derive(Debug)]
struct Xml {
    tag: String,
    start: usize,
    /// End of the start tag.
    open_end: usize,
    /// Start of the end tag; `open_end` for a self-closing element.
    close_start: usize,
    end: usize,
    self_closing: bool,
    children: Vec<Xml>,
}

static MARKUP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"<!--[\s\S]*?-->|<!\[CDATA\[[\s\S]*?\]\]>|<\?[\s\S]*?\?>|<(/?)([\w:.-]+)((?:\s+[\w:.-]+\s*=\s*(?:"[^"]*"|'[^']*'))*)\s*(/?)>"#,
    )
    .expect("a valid pattern")
});
static NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(\sName\s*=\s*)("[^"]*"|'[^']*')"#).expect("a valid pattern"));

fn parse_solution(text: &str) -> IdeResult<Xml> {
    let element = |tag: &str, start, end, self_closing| Xml {
        tag: tag.to_owned(),
        start,
        open_end: end,
        close_start: end,
        end,
        self_closing,
        children: Vec::new(),
    };
    let mut stack = vec![element("", 0, 0, false)];
    let close = |stack: &mut Vec<Xml>, close_start, end| {
        if let Some(mut open) = stack.pop_if(|open| !open.tag.is_empty()) {
            (open.close_start, open.end) = (close_start, end);
            stack.last_mut().expect("the document stays on the stack").children.push(open);
        }
    };
    for m in MARKUP.captures_iter(text) {
        let (Some(all), Some(tag)) = (m.get(0), m.get(2)) else { continue };
        if !m[1].is_empty() {
            close(&mut stack, all.start(), all.end());
            continue;
        }
        let new = element(tag.as_str(), all.start(), all.end(), !m[4].is_empty());
        if new.self_closing {
            stack.last_mut().expect("the document stays on the stack").children.push(new);
        } else {
            stack.push(new);
        }
    }
    while stack.len() > 1 {
        close(&mut stack, text.len(), text.len());
    }
    let solution = stack.remove(0).children.into_iter().find(|e| e.tag == "Solution");
    solution.ok_or_else(|| IdeError::invalid("No <Solution> element"))
}

fn unescape(text: &str) -> String {
    quick_xml::escape::unescape(text).map(|t| t.into_owned()).unwrap_or_else(|_| text.to_owned())
}

fn folder_name(path: &[String]) -> String {
    let path = path.join("/").replace('&', "&amp;").replace('<', "&lt;");
    format!("/{}/", path.replace('"', "&quot;").replace('\'', "&apos;"))
}

fn xml_folders<'a>(text: &str, solution: &'a Xml) -> Vec<(&'a Xml, Vec<String>)> {
    let folders = solution.children.iter().filter(|e| e.tag == "Folder");
    folders
        .map(|e| {
            let name = NAME.captures(&text[e.start..e.open_end]).map(|c| c[2].to_owned()).unwrap_or_default();
            let name = unescape(name.trim_matches(['"', '\'']));
            (e, name.split('/').filter(|n| !n.is_empty()).map(str::to_owned).collect())
        })
        .collect()
}

/// Gives the folders the path `next` returns for theirs.
fn rewrite_names(text: &str, next: impl Fn(&[String]) -> Option<Vec<String>>) -> IdeResult<String> {
    let solution = parse_solution(text)?;
    let mut out = text.to_owned();
    let mut found = false;
    for (element, path) in xml_folders(text, &solution).into_iter().rev() {
        let Some(to) = next(&path) else { continue };
        found = true;
        let open = &text[element.start..element.open_end];
        let renamed = NAME.replace(open, |c: &Captures| format!("{}\"{}\"", &c[1], folder_name(&to)));
        out.replace_range(element.start..element.open_end, &renamed);
    }
    if found { Ok(out) } else { Err(missing()) }
}

/// The white space before `at` on its line, unless something else is on it.
fn indent_at(text: &str, at: usize) -> Option<&str> {
    let indent = &text[text[..at].rfind('\n').map_or(0, |i| i + 1)..at];
    indent.chars().all(|c| c == ' ' || c == '\t').then_some(indent)
}

/// `<a />` as `<a>`.
fn opened(text: &str, element: &Xml) -> String {
    let open = text[element.start..element.open_end].trim_end_matches("/>").trim_end();
    format!("{open}>")
}

fn add_xml(text: &str, path: &[String]) -> IdeResult<String> {
    let solution = parse_solution(text)?;
    let folder = format!(r#"<Folder Name="{}" />"#, folder_name(path));
    let outer = indent_at(text, solution.start).unwrap_or_default();
    if solution.self_closing {
        let open = opened(text, &solution);
        let (before, after) = (&text[..solution.start], &text[solution.end..]);
        return Ok(format!("{before}{open}\n{outer}  {folder}\n{outer}</Solution>{after}"));
    }
    let children = &solution.children;
    // After the folders, or where the CLI starts them: after the configurations, before the projects.
    let after =
        children.iter().rfind(|e| e.tag == "Folder").or_else(|| children.iter().find(|e| e.tag == "Configurations"));
    let indent = children.first().and_then(|e| indent_at(text, e.start)).map(str::to_owned);
    let indent = indent.unwrap_or_else(|| format!("{outer}  "));
    let at = after.map_or(solution.open_end, |e| e.end);
    let bare = children.is_empty() && !text[at..solution.close_start].contains('\n');
    let closing = if bare { format!("\n{outer}") } else { String::new() };
    Ok(format!("{}\n{indent}{folder}{closing}{}", &text[..at], &text[at..]))
}

/// The element's start; the line break before it, when nothing else is on its line.
fn with_indent(text: &str, element: &Xml) -> usize {
    indent_at(text, element.start).map_or(element.start, |indent| (element.start - indent.len()).saturating_sub(1))
}

fn remove_xml(text: &str, path: &[String]) -> IdeResult<String> {
    let parent = &path[..path.len().saturating_sub(1)];
    let solution = parse_solution(text)?;
    let folders = xml_folders(text, &solution);
    let find = |path: &[String]| folders.iter().find(|(_, p)| p == path).map(|(e, _)| *e);
    let up = find(parent).filter(|_| !parent.is_empty());
    let shorten = |own: &[String]| own.starts_with(path).then(|| [parent, &own[path.len()..]].concat());
    // The folder's own element first: its content goes to the parent, then its subfolders lose its name. Without an
    // element of its own, the parent takes over this one, with everything in it.
    let Some(own) = find(path).filter(|_| parent.is_empty() || up.is_some()) else {
        return rewrite_names(text, shorten);
    };
    let mut cuts = vec![(with_indent(text, own)..own.end, String::new())];
    // Only a folder can hold solution items.
    let moved: Vec<&Xml> = own.children.iter().filter(|e| !parent.is_empty() || e.tag != "File").collect();
    if let Some(first) = moved.first() {
        let content: String = moved.iter().map(|e| &text[with_indent(text, e)..e.end]).collect();
        match up {
            None => {
                cuts[0].1 = match (indent_at(text, first.start), indent_at(text, own.start)) {
                    (Some(inner), Some(outer)) if !inner.is_empty() => {
                        content.replace(&format!("\n{inner}"), &format!("\n{outer}"))
                    }
                    _ => content,
                };
            }
            Some(up) if up.self_closing => {
                let indent = indent_at(text, up.start).unwrap_or_default();
                cuts.push((up.start..up.end, format!("{}{content}\n{indent}</Folder>", opened(text, up))));
            }
            Some(up) => {
                let last = up.children.last().map_or(up.open_end, |e| e.end);
                cuts.push((last..last, content));
            }
        }
    }
    cuts.sort_by_key(|(range, _)| std::cmp::Reverse(range.start));
    let mut out = text.to_owned();
    for (range, insert) in cuts {
        out.replace_range(range, &insert);
    }
    let left = parse_solution(&out)?;
    if xml_folders(&out, &left).iter().any(|(_, p)| p.starts_with(path)) {
        rewrite_names(&out, shorten)
    } else {
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SLN: &str = concat!(
        "\nMicrosoft Visual Studio Solution File, Format Version 12.00\n# Visual Studio Version 17\n",
        "Project(\"{FAE04EC0-301F-11D3-BF4B-00C04F79EFBC}\") = \"App\", \"App\\App.csproj\", \"{00000001-0000-0000-0000-000000000000}\"\nEndProject\n",
        "Project(\"{2150E333-8FDC-42A3-9474-1A3956D46DE8}\") = \"src\", \"src\", \"{00000002-0000-0000-0000-000000000000}\"\n",
        "\tProjectSection(SolutionItems) = preProject\n\t\treadme.md = readme.md\n\tEndProjectSection\nEndProject\n",
        "Project(\"{2150E333-8FDC-42A3-9474-1A3956D46DE8}\") = \"libs\", \"libs\", \"{00000003-0000-0000-0000-000000000000}\"\nEndProject\n",
        "Project(\"{FAE04EC0-301F-11D3-BF4B-00C04F79EFBC}\") = \"Core\", \"src\\Core\\Core.csproj\", \"{00000004-0000-0000-0000-000000000000}\"\nEndProject\n",
        "Project(\"{FAE04EC0-301F-11D3-BF4B-00C04F79EFBC}\") = \"Api\", \"src\\Api\\Api.csproj\", \"{00000005-0000-0000-0000-000000000000}\"\nEndProject\n",
        "Global\n\tGlobalSection(SolutionConfigurationPlatforms) = preSolution\n\t\tDebug|Any CPU = Debug|Any CPU\n\tEndGlobalSection\n",
        "\tGlobalSection(NestedProjects) = preSolution\n",
        "\t\t{00000003-0000-0000-0000-000000000000} = {00000002-0000-0000-0000-000000000000}\n",
        "\t\t{00000004-0000-0000-0000-000000000000} = {00000003-0000-0000-0000-000000000000}\n",
        "\t\t{00000005-0000-0000-0000-000000000000} = {00000002-0000-0000-0000-000000000000}\n",
        "\tEndGlobalSection\nEndGlobal\n",
    );
    const SLNX: &str = r#"<Solution>
  <Configurations>
    <Platform Name="Any CPU" />
  </Configurations>
  <!-- <Folder Name="/src/"> -->
  <Folder Name="/src/">
    <File Path="readme.md" />
    <Project Path="src/Api/Api.csproj">
      <Build Project="false" />
    </Project>
  </Folder>
  <Folder Name="/src/libs/">
    <Project Path="src/Core/Core.csproj" />
  </Folder>
  <Project Path="App/App.csproj" />
</Solution>
"#;

    fn path(path: &str) -> Vec<String> {
        path.split('/').filter(|n| !n.is_empty()).map(str::to_owned).collect()
    }

    /// Every folder with the names of its solution items and projects.
    fn shape(file: &str, text: &str) -> Vec<String> {
        let solution = crate::dotnet::solution::parse(Path::new(file), text);
        let mut out: Vec<String> = solution
            .folders
            .iter()
            .map(|f| {
                let mut names: Vec<_> = f.files.iter().chain(&f.projects).filter_map(|p| p.file_name()).collect();
                names.sort();
                let names: Vec<_> = names.iter().map(|n| n.to_string_lossy()).collect();
                format!("{}: {}", f.path.join("/"), names.join(" ")).trim_end().to_owned()
            })
            .collect();
        out.sort();
        out
    }

    fn add(file: &str, text: &str, parent: &str, name: &str) -> String {
        add_folder(Path::new(file), text, &path(parent), name).unwrap()
    }

    fn rename(file: &str, text: &str, at: &str, name: &str) -> String {
        rename_folder(Path::new(file), text, &path(at), name).unwrap()
    }

    fn remove(file: &str, text: &str, at: &str) -> String {
        remove_folder(Path::new(file), text, &path(at)).unwrap()
    }

    const BOTH: [(&str, &str); 2] = [("a.sln", SLN), ("a.slnx", SLNX)];

    #[test]
    fn a_new_folder_changes_nothing_else() {
        for (file, text) in BOTH {
            for (parent, name, line) in [("", "tests & more", "tests & more:"), ("src/libs", "deep", "src/libs/deep:")]
            {
                let next = add(file, text, parent, name);
                let mut expected = [shape(file, text), vec![line.to_owned()]].concat();
                expected.sort();
                assert_eq!(shape(file, &next), expected, "{file}");
                assert!(text.lines().all(|line| next.lines().any(|l| l == line)), "{file}");
            }
            assert_eq!(remove(file, &add(file, text, "src", "x"), "src/x"), text, "removing it undoes it");
        }
    }

    #[test]
    fn a_folder_is_renamed_with_everything_in_it() {
        for (file, text) in BOTH {
            let code = shape(file, &rename(file, text, "src", "code $1"));
            assert_eq!(code, ["code $1/libs: Core.csproj", "code $1: Api.csproj readme.md"], "{file}");
            let lib = shape(file, &rename(file, text, "src/libs", "lib"));
            assert_eq!(lib, ["src/lib: Core.csproj", "src: Api.csproj readme.md"], "{file}");
        }
    }

    #[test]
    fn the_content_of_a_removed_folder_moves_up() {
        for (file, text) in BOTH {
            let top = remove(file, text, "src");
            assert_eq!(shape(file, &top), ["libs: Core.csproj"], "{file}");
            assert!(top.contains("Api.csproj") && !top.contains("readme.md"), "{file}: {top}");
            assert_eq!(
                shape(file, &remove(file, text, "src/libs")),
                ["src: Api.csproj Core.csproj readme.md"],
                "{file}"
            );

            let outer = add(file, text, "", "outer");
            let inner = if file.ends_with('x') {
                outer.replace("<Folder Name=\"/src/", "<Folder Name=\"/outer/src/")
            } else {
                let guid = outer.split("= \"outer\", \"outer\", \"").nth(1).unwrap().split('"').next().unwrap();
                let id = |n: u8| format!("{{0000000{n}-0000-0000-0000-000000000000}}");
                let pair = format!("\t\t{} = {}", id(3), id(2));
                outer.replace(&pair, &format!("{pair}\n\t\t{} = {guid}", id(2)))
            };
            assert_eq!(shape(file, &inner)[1], "outer/src: Api.csproj readme.md", "{file}");
            let removed = remove(file, &inner, "outer/src");
            assert_eq!(shape(file, &removed), ["outer/libs: Core.csproj", "outer: Api.csproj readme.md"], "{file}");
        }
    }

    #[test]
    fn a_folder_that_is_gone_is_reported() {
        for (file, text) in BOTH {
            let file = Path::new(file);
            assert!(rename_folder(file, text, &path("nope"), "x").is_err());
            assert!(remove_folder(file, text, &path("src/nope")).is_err());
        }
    }

    #[test]
    fn a_classic_solution_gets_the_sections_it_lacks() {
        let bare = "Microsoft Visual Studio Solution File, Format Version 12.00\n";
        let nested = add("a.sln", &add("a.sln", bare, "", "a"), "a", "b");
        assert_eq!(shape("a.sln", &nested), ["a/b:", "a:"]);
        assert!(nested.ends_with("\tEndGlobalSection\nEndGlobal\n"), "{nested}");
        let global = format!("{bare}Global\nEndGlobal\n");
        let nested = add("a.sln", &add("a.sln", &global, "", "a"), "a", "b");
        assert_eq!(shape("a.sln", &nested), ["a/b:", "a:"]);
        assert_eq!(nested.matches("\nGlobal\n").count(), 1);
    }

    #[test]
    fn an_xml_solution_keeps_its_layout() {
        let file = "a.slnx";
        assert_eq!(
            add(file, "<Solution>\n  <Project Path=\"A.csproj\" />\n</Solution>\n", "", "a"),
            "<Solution>\n  <Folder Name=\"/a/\" />\n  <Project Path=\"A.csproj\" />\n</Solution>\n"
        );
        assert_eq!(add(file, "<Solution />\n", "", "a"), "<Solution>\n  <Folder Name=\"/a/\" />\n</Solution>\n");
        assert_eq!(add(file, "<Solution></Solution>", "", "a"), "<Solution>\n  <Folder Name=\"/a/\" />\n</Solution>");
        let top = remove(file, SLNX, "src");
        let moved = "\n  <Project Path=\"src/Api/Api.csproj\">\n    <Build Project=\"false\" />\n  </Project>\n  <Folder Name=\"/libs/\">\n";
        assert!(top.contains(moved), "{top}");
        let closed = "<Solution>\n  <Folder Name=\"/src/\" />\n  <Folder Name=\"/src/libs/\">\n    <Project Path=\"C.csproj\" />\n  </Folder>\n</Solution>\n";
        assert_eq!(
            remove(file, closed, "src/libs"),
            "<Solution>\n  <Folder Name=\"/src/\">\n    <Project Path=\"C.csproj\" />\n  </Folder>\n</Solution>\n"
        );
    }

    #[test]
    fn a_parent_may_have_no_element_of_its_own() {
        let (file, text) =
            ("a.slnx", "<Solution>\n  <Folder Name=\"/a/b/\">\n    <File Path=\"x.md\" />\n  </Folder>\n</Solution>\n");
        assert_eq!(shape(file, &remove(file, text, "a/b")), ["a: x.md"]);
        assert_eq!(shape(file, &remove(file, text, "a")), ["b: x.md"]);
        assert_eq!(shape(file, &rename(file, text, "a", "c")), ["c/b: x.md"]);
    }

    #[test]
    fn names_are_checked_against_the_same_level() {
        let folders = crate::dotnet::solution::parse(Path::new("a.slnx"), SLNX).folders;
        assert_eq!(child_folders(&folders, &[]), ["src"]);
        assert_eq!(child_folders(&folders, &path("src")), ["libs"]);
        assert_eq!(name_problem(" ", &[]), Some(NameProblem::Empty));
        assert_eq!(name_problem("a/b", &[]), Some(NameProblem::Characters));
        assert_eq!(name_problem("a\"b", &[]), Some(NameProblem::Characters));
        assert_eq!(name_problem("SRC", &["src"]), Some(NameProblem::Taken));
        assert_eq!(name_problem("测试 1.0", &["src"]), None);
        let folder = |at: &str| Folder { path: path(at), ..Default::default() };
        let folders = [folder("a"), folder("Libs"), folder("a/libs"), folder("a/a")];
        assert_eq!(move_up_conflict(&folders, &path("a")), Some("libs"));
        assert_eq!(move_up_conflict(&[folder("a"), folder("a/a")], &path("a")), None);
    }

    #[test]
    fn only_what_changed_is_replaced() {
        assert_eq!(replacement("abcd", "abXcd"), (2..2, "X"));
        assert_eq!(replacement("aaa", "aa"), (2..3, ""));
        assert_eq!(replacement("same", "same"), (4..4, ""));
        assert_eq!(replacement("aéb", "aèb"), (1..3, "è"));
    }
}
