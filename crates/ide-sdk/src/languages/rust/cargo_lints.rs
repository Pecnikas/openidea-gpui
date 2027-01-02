//! The levels of rustc's and Clippy's lints in `Cargo.toml`, and the options of `clippy.toml`. An edit keeps the
//! comments and the layout of the file.

use std::path::{Path, PathBuf};
use toml_edit::{DocumentMut, InlineTable, Item, Table, TableLike, Value, value};

/// The manifest that has the lint levels of a package.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LintManifest {
    pub path: PathBuf,
    /// The levels are those of `[workspace.lints]`, which the package takes.
    pub workspace: bool,
    /// The name of the package, for its own levels.
    pub package: Option<String>,
}

/// The tool that `lint` belongs to, as `[lints]` names it, and the lint's own name.
fn split(lint: &str) -> (&str, &str) {
    lint.split_once("::").unwrap_or(("rust", lint))
}

/// The groups of a tool: a level for one of them is a level for many lints.
fn is_group(tool: &str, name: &str) -> bool {
    let groups: &[&str] = match tool {
        "clippy" => &[
            "all",
            "cargo",
            "complexity",
            "correctness",
            "nursery",
            "pedantic",
            "perf",
            "restriction",
            "style",
            "suspicious",
        ],
        _ => &["future_incompatible", "let_underscore", "nonstandard_style", "unused", "warnings"],
    };
    groups.contains(&name.replace('-', "_").as_str()) || (tool == "rust" && name.contains("_20") && name.len() > 8)
}

fn inherits(manifest: &DocumentMut) -> bool {
    let lints = manifest.get("lints").and_then(Item::as_table_like);
    lints.and_then(|l| l.get("workspace")).and_then(Item::as_bool) == Some(true)
}

/// The manifest for the lints of the Rust file `file`: that of its package, or of the workspace when the package has
/// `lints.workspace = true`. `read` gives the text of a file, an unsaved one too.
pub fn lint_manifest(file: &Path, read: &dyn Fn(&Path) -> Option<String>) -> Option<LintManifest> {
    let parsed = |dir: &Path| {
        let path = dir.join("Cargo.toml");
        let manifest = read(&path)?.parse::<DocumentMut>().ok()?;
        Some((path, manifest))
    };
    let (path, own) =
        file.ancestors().skip(1).find_map(|dir| parsed(dir).filter(|(_, m)| m.contains_key("package")))?;
    if !inherits(&own) {
        let package = own.get("package")?.get("name")?.as_str().map(str::to_owned);
        return Some(LintManifest { path, workspace: false, package });
    }
    let dir = path.parent()?;
    let named = own.get("package").and_then(|p| p.get("workspace")).and_then(Item::as_str).map(|w| dir.join(w));
    let (path, _) = match named {
        Some(root) => parsed(&root)?,
        None => dir.ancestors().find_map(|dir| parsed(dir).filter(|(_, m)| m.contains_key("workspace")))?,
    };
    Some(LintManifest { path, workspace: true, package: None })
}

/// The table of `tool` in `[lints]` or `[workspace.lints]`.
fn levels<'a>(manifest: &'a DocumentMut, workspace: bool, tool: &str) -> Option<&'a dyn TableLike> {
    let lints = if workspace { manifest.get("workspace")?.get("lints")? } else { manifest.get("lints")? };
    lints.get(tool)?.as_table_like()
}

/// The entry of `name` in the table, whichever way its words are joined.
fn entry<'a>(table: &'a dyn TableLike, name: &str) -> Option<(&'a str, &'a Item)> {
    table.iter().find(|(key, _)| key.replace('-', "_") == name)
}

fn level_in(item: &Item) -> Option<&str> {
    item.as_str().or_else(|| item.as_table_like()?.get("level")?.as_str())
}

fn priority(item: &Item) -> i64 {
    item.as_table_like().and_then(|t| t.get("priority")).and_then(Item::as_integer).unwrap_or(0)
}

/// The level the manifest gives `lint` (`clippy::len_zero`, `dead_code`) by its name.
pub fn lint_level(manifest: &str, workspace: bool, lint: &str) -> Option<String> {
    let manifest = manifest.parse::<DocumentMut>().ok()?;
    let (tool, name) = split(lint);
    entry(levels(&manifest, workspace, tool)?, name).and_then(|(_, item)| level_in(item)).map(str::to_owned)
}

/// The child table `key`, made when it is missing; one that only holds tables has no heading of its own.
fn child<'a>(parent: &'a mut dyn TableLike, key: &str, implicit: bool) -> Option<&'a mut dyn TableLike> {
    if !parent.contains_key(key) {
        let mut table = Table::new();
        table.set_implicit(implicit);
        parent.insert(key, Item::Table(table));
    }
    parent.get_mut(key)?.as_table_like_mut()
}

/// `manifest` with `level` for `lint`. `None` when it cannot be read, or has another shape than cargo takes.
pub fn with_lint_level(manifest: &str, workspace: bool, lint: &str, level: &str) -> Option<String> {
    let mut document = manifest.parse::<DocumentMut>().ok()?;
    let (tool, name) = split(lint);
    let root: &mut dyn TableLike = document.as_table_mut();
    let owner = if workspace { root.get_mut("workspace")?.as_table_like_mut()? } else { root };
    let table = child(child(owner, "lints", true)?, tool, false)?;
    let known = entry(table, name).map(|(key, _)| key.to_owned());
    if let Some(key) = known {
        let item = table.get_mut(&key)?;
        // The priority stays, and so does a comment behind the value.
        let old = match item.as_table_like_mut() {
            Some(own) => own.get_mut("level")?.as_value_mut()?,
            None => item.as_value_mut()?,
        };
        let decor = old.decor().clone();
        *old = level.into();
        *old.decor_mut() = decor;
        return Some(document.to_string());
    }
    // Of a group and a lint of the same priority either may win.
    let above = table.iter().filter(|(key, _)| is_group(tool, key)).map(|(_, item)| priority(item)).max();
    let own = match above.filter(|group| *group >= 0) {
        Some(group) => {
            let mut own = InlineTable::new();
            own.insert("level", level.into());
            own.insert("priority", (group + 1).into());
            Item::Value(Value::InlineTable(own))
        }
        None => value(level),
    };
    table.insert(name, own);
    Some(document.to_string())
}

/// The option of `clippy.toml` that lifts a limit, by the lint that reports it.
const LIMITS: [(&str, &str); 3] = [
    ("clippy::cognitive_complexity", "cognitive-complexity-threshold"),
    ("clippy::too_many_arguments", "too-many-arguments-threshold"),
    ("clippy::too_many_lines", "too-many-lines-threshold"),
];
/// The option of `clippy.toml` that leaves tests out of a lint.
const IN_TESTS: [(&str, &str); 6] = [
    ("clippy::dbg_macro", "allow-dbg-in-tests"),
    ("clippy::expect_used", "allow-expect-in-tests"),
    ("clippy::indexing_slicing", "allow-indexing-slicing-in-tests"),
    ("clippy::panic", "allow-panic-in-tests"),
    ("clippy::print_stdout", "allow-print-in-tests"),
    ("clippy::unwrap_used", "allow-unwrap-in-tests"),
];

/// The option of `clippy.toml`, with its value, after which Clippy no longer reports `message` of `lint`.
pub fn clippy_option(lint: &str, message: &str) -> Option<(&'static str, String)> {
    let of = |options: &[(&str, &'static str)]| options.iter().find(|(l, _)| *l == lint).map(|(_, option)| *option);
    if let Some(option) = of(&IN_TESTS) {
        return Some((option, "true".into()));
    }
    // `this function has too many arguments (8/7)`
    let (_, counts) = message.rsplit_once('(')?;
    let (found, _) = counts.split_once('/')?;
    Some((of(&LIMITS)?, found.trim().parse::<u32>().ok()?.to_string()))
}

/// The configuration of Clippy for the package in `dir`: the nearest `clippy.toml` or `.clippy.toml` from there up.
pub fn clippy_config(dir: &Path, read: &dyn Fn(&Path) -> Option<String>) -> Option<(PathBuf, String)> {
    let names = [".clippy.toml", "clippy.toml"];
    dir.ancestors().flat_map(|dir| names.map(|name| dir.join(name))).find_map(|path| Some((path.clone(), read(&path)?)))
}

/// Where a new `clippy.toml` goes: beside the manifest of the workspace around the package in `dir`, else beside its own.
pub fn new_clippy_config(dir: &Path, read: &dyn Fn(&Path) -> Option<String>) -> PathBuf {
    let workspace = |dir: &&Path| {
        let manifest = read(&dir.join("Cargo.toml")).and_then(|text| text.parse::<DocumentMut>().ok());
        manifest.is_some_and(|m| m.contains_key("workspace"))
    };
    dir.ancestors().find(workspace).unwrap_or(dir).join("clippy.toml")
}

/// `config` with `option` set to `to`; `None` when it says so already or cannot be read.
pub fn with_clippy_option(config: &str, option: &str, to: &str) -> Option<String> {
    let mut document = config.parse::<DocumentMut>().ok()?;
    let new: Value = to.parse().ok()?;
    let known = entry(document.as_table(), &option.replace('-', "_")).map(|(key, _)| key.to_owned());
    let Some(key) = known else {
        document.insert(option, Item::Value(new));
        return Some(document.to_string());
    };
    let old = document.get_mut(&key)?.as_value_mut()?;
    let decor = old.decor().clone();
    old.decor_mut().clear();
    if old.to_string() == to {
        return None;
    }
    *old = new;
    *old.decor_mut() = decor;
    Some(document.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn a_level_goes_into_the_manifest_and_leaves_the_rest_as_it_is() {
        let before = "# The app.\n[package]\nname   = \"app\" # aligned\n\n[dependencies]\nserde = \"1\"\n";
        assert_eq!(
            with_lint_level(before, false, "clippy::len_zero", "allow").unwrap(),
            format!("{before}\n[lints.clippy]\nlen_zero = \"allow\"\n")
        );
        assert_eq!(
            with_lint_level(before, false, "dead_code", "deny").unwrap(),
            format!("{before}\n[lints.rust]\ndead_code = \"deny\"\n")
        );
        let before = "[workspace]\nmembers = [\"a\"]\n\n[workspace.lints.clippy]\n# Too noisy.\n\
                      pedantic = { level = \"warn\", priority = -1 }\nlen_zero = \"warn\" # why\n\n[profile.dev]\ndebug = 1\n";
        let after = with_lint_level(before, true, "clippy::len_zero", "deny").unwrap();
        assert_eq!(after, before.replace("len_zero = \"warn\"", "len_zero = \"deny\""));
        let after = with_lint_level(before, true, "clippy::pedantic", "allow").unwrap();
        assert_eq!(after, before.replace("{ level = \"warn\"", "{ level = \"allow\""));
        let after = with_lint_level(before, true, "clippy::todo", "warn").unwrap();
        assert_eq!(after, before.replace("# why\n", "# why\ntodo = \"warn\"\n"));
        assert_eq!(lint_level(before, true, "clippy::len_zero").as_deref(), Some("warn"));
        assert_eq!(lint_level(before, true, "clippy::pedantic").as_deref(), Some("warn"));
        assert_eq!(lint_level(before, true, "len_zero"), None);
        assert_eq!(with_lint_level("[package", false, "dead_code", "allow"), None);
    }

    #[test]
    fn a_lint_wins_over_a_group_of_its_manifest() {
        let before = "[lints.clippy]\nall = \"deny\"\n";
        assert_eq!(
            with_lint_level(before, false, "clippy::len_zero", "allow").unwrap(),
            format!("{before}len_zero = {{ level = \"allow\", priority = 1 }}\n")
        );
    }

    #[test]
    fn the_levels_are_the_packages_own_or_the_workspaces() {
        // By path: joined on Windows, its text has another separator.
        let files: BTreeMap<&Path, &str> = [
            ("/w/Cargo.toml", "[workspace]\nmembers = [\"*\"]\n"),
            ("/w/a/Cargo.toml", "[package]\nname = \"a\"\n[lints]\nworkspace = true\n"),
            ("/w/b/Cargo.toml", "[package]\nname = \"b\"\n"),
        ]
        .map(|(path, text)| (Path::new(path), text))
        .into();
        let read = |path: &Path| files.get(path).map(|t| (*t).to_owned());
        let of = |file: &str| lint_manifest(Path::new(file), &read);
        let shared = LintManifest { path: "/w/Cargo.toml".into(), workspace: true, package: None };
        assert_eq!(of("/w/a/src/lib.rs"), Some(shared));
        let own = LintManifest { path: "/w/b/Cargo.toml".into(), workspace: false, package: Some("b".into()) };
        assert_eq!(of("/w/b/src/deep/mod.rs"), Some(own));
        assert_eq!(of("/w/loose.rs"), None);
    }

    #[test]
    fn a_limit_and_an_exception_for_tests_go_into_clippys_configuration() {
        let many = "this function has too many arguments (9/7)";
        assert_eq!(
            clippy_option("clippy::too_many_arguments", many),
            Some(("too-many-arguments-threshold", "9".to_owned()))
        );
        let unwrap = clippy_option("clippy::unwrap_used", "used `unwrap()` on a `Result` value");
        assert_eq!(unwrap, Some(("allow-unwrap-in-tests", "true".to_owned())));
        assert_eq!(clippy_option("clippy::len_zero", "length comparison to zero (1/2)"), None);
        let before = "# Ours.\nmsrv = \"1.80\"\ntoo-many-arguments-threshold = 8 # enough\n";
        assert_eq!(
            with_clippy_option(before, "too-many-arguments-threshold", "9").unwrap(),
            before.replace("= 8", "= 9")
        );
        assert_eq!(with_clippy_option(before, "too-many-arguments-threshold", "8"), None);
        assert_eq!(
            with_clippy_option(before, "allow-unwrap-in-tests", "true").unwrap(),
            format!("{before}allow-unwrap-in-tests = true\n")
        );
        let read = |path: &Path| (path == Path::new("/w/clippy.toml")).then(|| before.to_owned());
        assert_eq!(clippy_config(Path::new("/w/a"), &read).unwrap().0, Path::new("/w/clippy.toml"));
        let read = |path: &Path| (path == Path::new("/w/Cargo.toml")).then(|| "[workspace]\n".to_owned());
        assert_eq!(new_clippy_config(Path::new("/w/a"), &read), Path::new("/w/clippy.toml"));
        assert_eq!(new_clippy_config(Path::new("/other"), &read), Path::new("/other/clippy.toml"));
    }
}
