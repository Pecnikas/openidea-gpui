//! Check Cargo Dependencies (Tools): cargo-audit's advisories, cargo-deny's findings when the workspace has a
//! `deny.toml`, and the dependencies cargo-machete finds unused, each in Problems at the entry of a `Cargo.toml` that
//! brings the crate in. Those of the three that are installed run; nothing is installed or changed.

use crate::app::backend::BackendEvent;
use crate::shell::workspace::{ToolId, Workspace};
use crate::ui::prompt::Level;
use gpui_kit::*;
use ide_core::{Diagnostic, IdeError, IdeEvent, IdeResult, Pos, Range, Severity};
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

actions!(cargo_check, [CheckDependencies]);

pub const SOURCES: [&str; 3] = ["cargo-audit", "cargo-deny", "cargo-machete"];

type Issues = BTreeMap<PathBuf, Vec<Diagnostic>>;

/// The files the last run on each project marked.
static MARKED: Mutex<BTreeMap<PathBuf, HashSet<PathBuf>>> = Mutex::new(BTreeMap::new());

#[derive(Debug, Default)]
pub struct Report {
    /// By tool.
    pub issues: BTreeMap<&'static str, Issues>,
    /// Tools that are not installed.
    pub missing: Vec<&'static str>,
    pub failed: Vec<String>,
}

/// A manifest of the workspace.
struct Manifest {
    path: PathBuf,
    text: String,
    /// Each dependency's package and where its entry's key is, in bytes.
    entries: Vec<(String, std::ops::Range<usize>)>,
}

fn entries(text: &str) -> Vec<(String, std::ops::Range<usize>)> {
    use toml::de::{DeTable, DeValue};
    fn of(table: &DeTable<'_>, out: &mut Vec<(String, std::ops::Range<usize>)>) {
        for kind in ["dependencies", "dev-dependencies", "build-dependencies"] {
            for (key, value) in table.get(kind).and_then(|t| t.get_ref().as_table()).into_iter().flatten() {
                let package = value.get_ref().as_table().and_then(|t| t.get("package")?.get_ref().as_str());
                out.push((package.unwrap_or(key.get_ref()).to_owned(), key.span()));
            }
        }
    }
    let Ok(manifest) = DeTable::parse(text) else { return Vec::new() };
    let manifest = manifest.get_ref();
    let table = |name: &str| manifest.get(name).and_then(|t| t.get_ref().as_table());
    let mut out = Vec::new();
    of(manifest, &mut out);
    let targets = table("target").into_iter().flat_map(|t| t.values());
    targets.filter_map(|t: &toml::Spanned<DeValue>| t.get_ref().as_table()).for_each(|t| of(t, &mut out));
    if let Some(workspace) = table("workspace") {
        of(workspace, &mut out);
    }
    out
}

fn manifests(root: &Path) -> Vec<Manifest> {
    let read = |path: PathBuf| {
        let text = std::fs::read_to_string(&path).ok()?;
        Some(Manifest { entries: entries(&text), path, text })
    };
    let Some(own) = read(root.join("Cargo.toml")) else { return Vec::new() };
    let members = own.text.parse::<toml::Table>().ok().and_then(|t| {
        let members = t.get("workspace")?.get("members")?.as_array()?.clone();
        Some(members.iter().filter_map(|m| m.as_str().map(str::to_owned)).collect::<Vec<_>>())
    });
    let members = ide_core::project_roots::expand_members(root, &members.unwrap_or_default(), "Cargo.toml");
    let others = members.into_iter().filter(|dir| dir != root).filter_map(|dir| read(dir.join("Cargo.toml")));
    [own].into_iter().chain(others).collect()
}

/// A package of `Cargo.lock`.
struct Locked {
    name: String,
    version: String,
    /// It is a package of the workspace itself.
    own: bool,
    needs: Vec<String>,
}

impl Locked {
    /// A dependency has its version only where the lock has several.
    fn needs(&self, other: &Locked) -> bool {
        self.needs.iter().any(|need| {
            let mut words = need.split(' ');
            words.next() == Some(&other.name) && words.next().is_none_or(|version| version == other.version)
        })
    }
}

struct Lock(Vec<Locked>);

impl Lock {
    fn read(text: &str) -> Self {
        let table: toml::Table = text.parse().unwrap_or_default();
        let package = |p: &toml::Value| {
            let text = |key: &str| Some(p.get(key)?.as_str()?.to_owned());
            let needs = p.get("dependencies").and_then(toml::Value::as_array).into_iter().flatten();
            let needs = needs.filter_map(|d| d.as_str().map(str::to_owned)).collect();
            Some(Locked { name: text("name")?, version: text("version")?, own: p.get("source").is_none(), needs })
        };
        Lock(table.get("package").and_then(toml::Value::as_array).into_iter().flatten().filter_map(package).collect())
    }

    /// The dependencies in `direct` that bring in `name`, the nearest ones: itself, when the workspace uses that
    /// version.
    fn brought_by(&self, name: &str, version: &str, direct: &HashSet<&str>) -> Vec<String> {
        let Some(start) = self.0.iter().position(|p| p.name == name && p.version == version) else {
            return direct.get(name).map(|n| (*n).to_owned()).into_iter().collect();
        };
        let (mut seen, mut next) = (HashSet::from([start]), VecDeque::from([(start, 0)]));
        let (mut found, mut depth) = (Vec::new(), usize::MAX);
        while let Some((at, steps)) = next.pop_front() {
            if steps > depth {
                break;
            }
            let package = &self.0[at];
            if direct.contains(package.name.as_str()) && self.0.iter().any(|p| p.own && p.needs(package)) {
                depth = steps;
                found.push(package.name.clone());
                continue;
            }
            for (i, user) in self.0.iter().enumerate() {
                if !user.own && user.needs(package) && seen.insert(i) {
                    next.push_back((i, steps + 1));
                }
            }
        }
        found
    }
}

/// Where problems of crates go.
struct Places {
    manifests: Vec<Manifest>,
    lock: Lock,
}

impl Places {
    fn read(root: &Path) -> Self {
        let lock = std::fs::read_to_string(root.join("Cargo.lock")).unwrap_or_default();
        Places { manifests: manifests(root), lock: Lock::read(&lock) }
    }

    /// Adds a problem of a crate to the entries that bring it in, else to the top of the workspace's manifest.
    fn mark(&self, (name, version): (&str, &str), issue: &Diagnostic, out: &mut Issues) {
        let direct: HashSet<&str> =
            self.manifests.iter().flat_map(|m| m.entries.iter().map(|(n, _)| n.as_str())).collect();
        let by = self.lock.brought_by(name, version, &direct);
        let mut placed = false;
        for manifest in &self.manifests {
            // One mark for an entry in each manifest, though `dev-dependencies` may repeat it.
            for found in &by {
                let Some((_, span)) = manifest.entries.iter().find(|(n, _)| n == found) else { continue };
                let mut issue = Diagnostic { range: range(&manifest.text, span), ..issue.clone() };
                if found != name {
                    issue.message = format!("{} (through {found})", issue.message);
                }
                out.entry(manifest.path.clone()).or_default().push(issue);
                placed = true;
            }
        }
        if !placed && let Some(own) = self.manifests.first() {
            out.entry(own.path.clone()).or_default().push(issue.clone());
        }
    }
}

fn range(text: &str, span: &std::ops::Range<usize>) -> Range {
    let pos = |at: usize| {
        let before = &text[..text.floor_char_boundary(at)];
        let line = before.rfind('\n').map_or(0, |i| i + 1);
        Pos::new(before.matches('\n').count() as u32, before[line..].encode_utf16().count() as u32)
    };
    Range::new(pos(span.start), pos(span.end))
}

fn problem(source: &str, severity: Severity, code: Option<String>, message: String) -> Diagnostic {
    Diagnostic {
        range: Range::new(Pos::new(0, 0), Pos::new(0, 0)),
        severity,
        message,
        source: Some(source.into()),
        code,
        unnecessary: false,
        deprecated: false,
        server: None,
    }
}

/// `cargo audit --json`: the vulnerabilities and the warnings (unmaintained, unsound, yanked).
fn audit(json: &str, places: &Places) -> Result<Issues, serde_json::Error> {
    let report: serde_json::Value = serde_json::from_str(json)?;
    let mut out = Issues::new();
    let mut add = |item: &serde_json::Value, severity, kind: &str| {
        let text = |path: &str| item.pointer(path).and_then(serde_json::Value::as_str);
        let (Some(name), Some(version)) = (text("/package/name"), text("/package/version")) else { return };
        let title = text("/advisory/title").unwrap_or(kind);
        let patched = item.pointer("/versions/patched").and_then(serde_json::Value::as_array).into_iter().flatten();
        let patched: Vec<&str> = patched.filter_map(serde_json::Value::as_str).collect();
        let fixed = if patched.is_empty() { String::new() } else { format!(". Fixed in {}", patched.join(", ")) };
        let message = format!("{name} {version}: {title}{fixed}");
        let code = text("/advisory/id").map(str::to_owned);
        places.mark((name, version), &problem(SOURCES[0], severity, code, message), &mut out);
    };
    for item in report.pointer("/vulnerabilities/list").and_then(serde_json::Value::as_array).into_iter().flatten() {
        add(item, Severity::Error, "vulnerable");
    }
    for (kind, items) in report.get("warnings").and_then(serde_json::Value::as_object).into_iter().flatten() {
        items.as_array().into_iter().flatten().for_each(|item| add(item, Severity::Warning, kind));
    }
    Ok(out)
}

/// `cargo deny --format json check`: a JSON object per line.
fn deny(lines: &str, places: &Places) -> Issues {
    let mut out = Issues::new();
    let found = lines.lines().filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok());
    for item in found.filter(|v| v["type"] == "diagnostic") {
        let fields = &item["fields"];
        let severity = match fields["severity"].as_str() {
            Some("error") => Severity::Error,
            Some("warning") => Severity::Warning,
            _ => continue,
        };
        let text = |value: &serde_json::Value| value.as_str().map(str::to_owned);
        let message = text(&fields["message"]).unwrap_or_default();
        let krate = fields.pointer("/graphs/0/Krate").or_else(|| fields.pointer("/graphs/0"));
        let name = |key: &str| krate.and_then(|k| k.get(key)?.as_str()).unwrap_or_default();
        let (name, version) = (name("name"), name("version"));
        // What is wrong with it: "rejected: license is not explicitly allowed".
        let labels = fields["labels"].as_array().into_iter().flatten();
        let label = labels.filter_map(|l| l["message"].as_str()).find(|m| !m.is_empty() && *m != message);
        let message = label.map_or(message.clone(), |label| format!("{message} ({label})"));
        let message = if name.is_empty() { message } else { format!("{name} {version}: {message}") };
        places.mark((name, version), &problem(SOURCES[1], severity, text(&fields["code"]), message), &mut out);
    }
    out
}

/// `cargo machete --json`: the unused dependencies of each package, at their own entries.
fn machete(json: &str, root: &Path, places: &Places) -> Result<Issues, serde_json::Error> {
    #[derive(serde::Deserialize)]
    struct Found {
        crates: Vec<Package>,
    }
    #[derive(serde::Deserialize)]
    struct Package {
        manifest_path: PathBuf,
        unused: Vec<String>,
    }
    let mut out = Issues::new();
    for package in serde_json::from_str::<Found>(json)?.crates {
        let path = root.join(package.manifest_path.strip_prefix(".").unwrap_or(&package.manifest_path));
        let Some(manifest) = places.manifests.iter().find(|m| m.path == path) else { continue };
        for name in package.unused {
            // It names them as the manifest or as the code does.
            let is = |n: &str| n.replace('-', "_") == name.replace('-', "_");
            let Some((_, span)) = manifest.entries.iter().find(|(n, _)| is(n)) else { continue };
            let mut issue = problem(SOURCES[2], Severity::Warning, None, format!("{name} is not used by this package"));
            (issue.range, issue.unnecessary) = (range(&manifest.text, span), true);
            out.entry(path.clone()).or_default().push(issue);
        }
    }
    Ok(out)
}

/// What a tool wrote, `None` when it is not installed.
fn output(tool: &str, args: &[&str], root: &Path) -> std::io::Result<Option<std::process::Output>> {
    let program = ide_dap::adapter::resolve_binary(tool, root).or_else(|| {
        let bin =
            dirs::home_dir()?.join(".cargo/bin").join(if cfg!(windows) { format!("{tool}.exe") } else { tool.into() });
        bin.is_file().then_some(bin)
    });
    let Some(program) = program else { return Ok(None) };
    ide_core::process::prepare(std::process::Command::new(program).current_dir(root)).args(args).output().map(Some)
}

/// Runs the tools on the workspace at `root`. Blocking; cargo-audit and cargo-deny fetch the advisory database.
pub fn run(root: &Path) -> IdeResult<Report> {
    let places = Places::read(root);
    if places.manifests.is_empty() {
        return Err(IdeError::invalid("There is no Cargo.toml in the project folder"));
    }
    let mut report = Report::default();
    let first_line = |bytes: &[u8]| {
        let text = String::from_utf8_lossy(bytes);
        text.lines()
            .map(str::trim)
            .find(|l| l.starts_with("error") || l.contains("rror:"))
            .unwrap_or("no report")
            .to_owned()
    };
    for tool in SOURCES {
        let args: &[&str] = match tool {
            "cargo-audit" => &["audit", "--json"],
            "cargo-deny" if root.join("deny.toml").is_file() => &["--format", "json", "check"],
            "cargo-deny" => continue,
            _ => &["--json"],
        };
        let out = match output(tool, args, root) {
            Ok(Some(out)) => out,
            Ok(None) => {
                report.missing.push(tool);
                continue;
            }
            Err(e) => {
                report.failed.push(format!("{tool}: {e}"));
                continue;
            }
        };
        let text = String::from_utf8_lossy(&out.stdout);
        let issues = match tool {
            "cargo-audit" => audit(&text, &places),
            "cargo-deny" => {
                let lines = String::from_utf8_lossy(&out.stderr);
                if lines.contains("\"type\":\"summary\"") || lines.contains("\"type\":\"diagnostic\"") {
                    Ok(deny(&lines, &places))
                } else {
                    report.failed.push(format!("{tool}: {}", first_line(&out.stderr)));
                    continue;
                }
            }
            _ => machete(&text, root, &places),
        };
        match issues {
            Ok(issues) => _ = report.issues.insert(tool, issues),
            Err(_) => report.failed.push(format!("{tool}: {}", first_line(&out.stderr))),
        }
    }
    Ok(report)
}

/// What to publish for a run on `root`, by file and tool: the marks of the last run that are gone are cleared.
pub fn published(root: &Path, report: &Report) -> Vec<(PathBuf, &'static str, Vec<Diagnostic>)> {
    let now: HashSet<PathBuf> = report.issues.values().flat_map(|i| i.keys().cloned()).collect();
    let mut marked = MARKED.lock().unwrap_or_else(|e| e.into_inner());
    let last = marked.insert(root.to_path_buf(), now.clone()).unwrap_or_default();
    let mut out = Vec::new();
    for path in last.union(&now) {
        for (tool, issues) in &report.issues {
            out.push((path.clone(), *tool, issues.get(path).cloned().unwrap_or_default()));
        }
    }
    out
}

/// Runs the check on the open project and shows what it found.
pub fn check(ws: &mut Workspace, cx: &mut Context<Workspace>) {
    let Some(root) = ws.project().map(|p| p.root.clone()) else { return };
    let project = root.clone();
    let task = ws.backend().call_trusted(cx, move |_, _| async move {
        let ran = tokio::task::spawn_blocking(move || run(&root)).await;
        ran.map_err(|e| IdeError::unavailable(e.to_string()))?
    });
    let events = ws.backend().events.clone();
    cx.spawn(async move |this, cx| {
        let result = task.await;
        this.update(cx, |ws, cx| {
            let report = match result {
                Ok(report) => report,
                Err(e) => return ws.notify(Level::Error, e.message, cx),
            };
            if !report.failed.is_empty() {
                ws.notify(Level::Error, report.failed.join("; "), cx);
            }
            if !report.missing.is_empty() {
                let tools = report.missing.join(" ");
                let text = "Not installed: {tools}. Install with: cargo install --locked {tools}";
                ws.notify(Level::Info, crate::app::locale::message(text, "tools", &tools), cx);
            }
            events.update(cx, |_, cx| {
                for (path, tool, items) in published(&project, &report) {
                    let (path, source) = (path.into(), tool.to_owned());
                    cx.emit(BackendEvent::Ide(IdeEvent::Diagnostics { path, source, items }));
                }
            });
            if report.issues.values().any(|i| !i.is_empty()) {
                ws.problems().update(cx, |p, cx| p.set_tab(crate::code::analysis::problems::Tab::Project, cx));
                ws.show_tool(ToolId::Problems, cx);
            } else if !report.issues.is_empty() && report.failed.is_empty() {
                ws.notify(Level::Info, "No problems in the dependencies", cx);
            }
        })
        .ok();
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    /// A workspace whose `app` uses `time` through `chrono`, and `web` uses it itself.
    fn workspace() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let write = |path: &str, text: &str| {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write("Cargo.toml", "[workspace]\nmembers = [\"app\", \"web\"]\n");
        write(
            "app/Cargo.toml",
            "[package]\nname = \"app\"\n\n[dependencies]\nchrono = \"0.4\"\nserde-json = { package = \"serde_json\", version = \"1\" }\n",
        );
        write("web/Cargo.toml", "[package]\nname = \"web\"\n\n[target.'cfg(unix)'.dependencies]\ntime = \"0.1\"\n");
        write(
            "Cargo.lock",
            "[[package]]\nname = \"app\"\nversion = \"0.1.0\"\ndependencies = [\"chrono\", \"serde_json\"]\n\n[[package]]\nname = \"chrono\"\nsource = \"registry\"\nversion = \"0.4.0\"\ndependencies = [\"time 0.2.1\"]\n\n[[package]]\nname = \"time\"\nsource = \"registry\"\nversion = \"0.1.43\"\n\n[[package]]\nname = \"time\"\nsource = \"registry\"\nversion = \"0.2.1\"\n\n[[package]]\nname = \"web\"\nversion = \"0.1.0\"\ndependencies = [\"time 0.1.43\"]\n",
        );
        dir
    }

    fn shown(root: &Path, issues: &Issues) -> Vec<String> {
        let line = |(path, d): (&PathBuf, &Diagnostic)| {
            let path = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
            format!("{path}:{} {}", d.range.start.line + 1, d.message)
        };
        issues.iter().flat_map(|(path, all)| all.iter().map(move |d| (path, d))).map(line).collect()
    }

    #[test]
    fn advisories_are_at_the_entries_that_bring_the_crate_in() {
        let dir = workspace();
        let places = Places::read(dir.path());
        let advisory = |version: &str| {
            format!(
                r#"{{"advisory":{{"id":"RUSTSEC-2020-0071","title":"Potential segfault in the time crate"}},"versions":{{"patched":[">=0.2.23"]}},"package":{{"name":"time","version":"{version}"}}}}"#
            )
        };
        let json = format!(
            r#"{{"vulnerabilities":{{"list":[{},{}]}},"warnings":{{"yanked":[{{"kind":"yanked","advisory":null,"package":{{"name":"serde_json","version":"1.0.0"}}}}]}}}}"#,
            advisory("0.1.43"),
            advisory("0.2.1")
        );
        let found = audit(&json, &places).unwrap();
        assert_eq!(
            shown(dir.path(), &found),
            [
                "app/Cargo.toml:5 time 0.2.1: Potential segfault in the time crate. Fixed in >=0.2.23 (through chrono)",
                "app/Cargo.toml:6 serde_json 1.0.0: yanked",
                "web/Cargo.toml:5 time 0.1.43: Potential segfault in the time crate. Fixed in >=0.2.23",
            ]
        );
        assert_eq!(found[&dir.path().join("app/Cargo.toml")][1].severity, Severity::Warning);
        assert!(audit("error: no lockfile", &places).is_err());
    }

    #[test]
    fn findings_of_cargo_deny_name_their_reason() {
        let dir = workspace();
        let lines = r#"{"fields":{"code":"rejected","graphs":[{"Krate":{"name":"time","version":"0.1.43"},"parents":[]}],"labels":[{"column":12,"line":46,"message":"","span":"MIT"},{"column":12,"line":46,"message":"rejected: license is not explicitly allowed","span":"MIT"}],"message":"failed to satisfy license requirements","notes":[],"severity":"error"},"type":"diagnostic"}
{"fields":{"code":"license-not-encountered","message":"license was not encountered","severity":"help"},"type":"diagnostic"}
{"fields":{"message":"unmatched skip configuration","severity":"warning"},"type":"diagnostic"}
{"fields":{"advisories":{"errors":0}},"type":"summary"}"#;
        let found = deny(lines, &Places::read(dir.path()));
        assert_eq!(
            shown(dir.path(), &found),
            [
                "Cargo.toml:1 unmatched skip configuration",
                "web/Cargo.toml:5 time 0.1.43: failed to satisfy license requirements (rejected: license is not explicitly allowed)",
            ]
        );
    }

    #[test]
    fn unused_dependencies_are_greyed_in_their_manifest() {
        let dir = workspace();
        let json = r#"{"crates":[{"package_name":"app","manifest_path":"./app/Cargo.toml","unused":["chrono"],"ignored_used":[]}]}"#;
        let found = machete(json, dir.path(), &Places::read(dir.path())).unwrap();
        assert_eq!(shown(dir.path(), &found), ["app/Cargo.toml:5 chrono is not used by this package"]);
        assert!(found.values().flatten().all(|d| d.unnecessary));
    }

    #[test]
    fn a_second_run_clears_what_is_gone() {
        let root = PathBuf::from("/p/cargocheck-test");
        let issue = problem("cargo-audit", Severity::Error, None, "x".into());
        let report = |marked: bool| {
            let issues = Issues::from_iter(marked.then(|| (root.join("Cargo.toml"), vec![issue.clone()])));
            Report { issues: BTreeMap::from([("cargo-audit", issues)]), ..Default::default() }
        };
        assert_eq!(published(&root, &report(true))[0].2.len(), 1);
        assert_eq!(published(&root, &report(false)), [(root.join("Cargo.toml"), "cargo-audit", Vec::new())]);
        assert!(published(&root, &report(false)).is_empty());
    }
}
