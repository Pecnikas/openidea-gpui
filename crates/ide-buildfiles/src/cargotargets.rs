//! Which target of its Cargo package a Rust file belongs to, so that a run from the editor builds that target only:
//! `cargo test -p app` builds every test binary of the package for the sake of one test.

use std::path::Path;

/// A target of a package, as cargo's options name it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Selected {
    /// `--lib`, `--bin name`, `--test name`…
    pub args: Vec<String>,
    /// The `required-features` of the target.
    pub features: Vec<String>,
}

/// The folders of the targets cargo finds by itself, their tables and options.
const FOLDERS: [(&str, &str, &str); 4] = [
    ("src/bin/", "bin", "--bin"),
    ("tests/", "test", "--test"),
    ("examples/", "example", "--example"),
    ("benches/", "bench", "--bench"),
];

/// The target that `rel`, a path with `/` in the package at `dir`, is a part of. `None` when several may have it, or
/// when it is not clear: cargo then looks in all of them.
pub fn of_file(dir: &Path, rel: &str) -> Option<Selected> {
    let manifest: toml::Table = std::fs::read_to_string(dir.join("Cargo.toml")).ok()?.parse().ok()?;
    let package = manifest.get("package")?.get("name")?.as_str()?;
    for (folder, table, option) in FOLDERS {
        let Some(rest) = rel.strip_prefix(folder) else { continue };
        let of = |name: &str, path: &str| selected(&manifest, table, option, name, path);
        return match rest.split_once('/') {
            None => {
                let stem = rest.strip_suffix(".rs")?;
                of(stem, rel)
            }
            // `tests/api/main.rs` and its modules; `tests/common/mod.rs` has no target of its own.
            Some((name, _)) => {
                let main = format!("{folder}{name}/main.rs");
                dir.join(&main).is_file().then(|| of(name, &main))?
            }
        };
    }
    if let Some(found) = FOLDERS.iter().find_map(|(_, table, option)| explicit(&manifest, table, option, rel)) {
        return Some(found);
    }
    if !rel.starts_with("src/") {
        return None;
    }
    let lib = manifest.get("lib").and_then(|l| l.get("path")?.as_str()).unwrap_or("src/lib.rs");
    let has = |path: &str| dir.join(path).is_file();
    let (library, program) = (has(lib), has("src/main.rs"));
    let library_only = || Some(Selected { args: vec!["--lib".into()], features: Vec::new() });
    let main = || selected(&manifest, "bin", "--bin", package, "src/main.rs");
    match (library, program) {
        _ if rel == lib => library_only(),
        _ if rel == "src/main.rs" => main(),
        (true, false) => library_only(),
        (false, true) => main(),
        // A module of one of them, or of both.
        (true, true) => {
            let top = rel["src/".len()..].split('/').next()?.trim_end_matches(".rs");
            let declares = |path: &str| {
                let text = std::fs::read_to_string(dir.join(path)).unwrap_or_default();
                text.lines().any(|line| declares_module(line, top))
            };
            match (declares(lib), declares("src/main.rs")) {
                (true, false) => library_only(),
                (false, true) => main(),
                _ => None,
            }
        }
        (false, false) => None,
    }
}

/// Whether `line` is `mod name;`, with any visibility and attributes in front.
fn declares_module(line: &str, name: &str) -> bool {
    let line = line.split("//").next().unwrap_or_default();
    line.match_indices("mod ").any(|(at, _)| {
        let before = line[..at].chars().next_back();
        before.is_none_or(|c| c.is_whitespace() || c == ')' || c == ']')
            && line[at + 4..].trim_start().strip_prefix(name).is_some_and(|rest| rest.trim_start().starts_with(';'))
    })
}

/// The target of `table` whose `path` is `rel`.
fn explicit(manifest: &toml::Table, table: &str, option: &str, rel: &str) -> Option<Selected> {
    let entries = manifest.get(table)?.as_array()?;
    let entry = entries.iter().find(|e| {
        let path = e.get("path").and_then(toml::Value::as_str).unwrap_or_default();
        path.trim_start_matches("./").replace('\\', "/") == rel
    })?;
    entry_of(entry, option)
}

fn entry_of(entry: &toml::Value, option: &str) -> Option<Selected> {
    let name = entry.get("name")?.as_str()?;
    let features = entry.get("required-features").and_then(toml::Value::as_array);
    let features = features.into_iter().flatten().filter_map(|f| f.as_str().map(str::to_owned)).collect();
    Some(Selected { args: vec![option.to_owned(), name.to_owned()], features })
}

/// The target cargo makes of `path`: the one the manifest gives this path or name, else `name`, unless the manifest
/// turns cargo's own search off.
fn selected(manifest: &toml::Table, table: &str, option: &str, name: &str, path: &str) -> Option<Selected> {
    if let Some(found) = explicit(manifest, table, option, path) {
        return Some(found);
    }
    let entries = manifest.get(table).and_then(toml::Value::as_array);
    let named = entries.into_iter().flatten().find(|e| e.get("name").and_then(toml::Value::as_str) == Some(name));
    if let Some(entry) = named {
        // The name belongs to another file.
        return if entry.get("path").is_none() { entry_of(entry, option) } else { None };
    }
    let auto = manifest.get("package")?.get(format!("auto{table}{}", if table == "bench" { "es" } else { "s" }));
    (auto.and_then(toml::Value::as_bool) != Some(false))
        .then(|| Selected { args: vec![option.to_owned(), name.to_owned()], features: Vec::new() })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn package(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (rel, text) in files {
            let path = dir.path().join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        dir
    }

    #[test]
    fn a_file_belongs_to_the_target_cargo_makes_of_it() {
        let manifest = "[package]\nname = \"app\"\n[[example]]\nname = \"show\"\npath = \"examples/demo.rs\"\n\
                        required-features = [\"ui\"]\n[[test]]\nname = \"odd\"\npath = \"checks/odd.rs\"\n";
        let dir = package(&[
            ("Cargo.toml", manifest),
            ("src/lib.rs", "pub mod shared;\n#[cfg(test)] mod inside;\npub(crate) mod both;\n"),
            ("src/main.rs", "mod cli;\nmod both;\n// mod shared;\n"),
            ("src/bin/tool/main.rs", ""),
            ("tests/it/main.rs", ""),
            ("tests/common/mod.rs", ""),
        ]);
        let args = |rel: &str| of_file(dir.path(), rel).map(|s| s.args.join(" "));
        for (rel, expected) in [
            ("src/lib.rs", Some("--lib")),
            ("src/shared/deep.rs", Some("--lib")),
            ("src/inside.rs", Some("--lib")),
            ("src/main.rs", Some("--bin app")),
            ("src/cli.rs", Some("--bin app")),
            ("src/both.rs", None),
            ("src/unknown.rs", None),
            ("src/bin/one.rs", Some("--bin one")),
            ("src/bin/tool/main.rs", Some("--bin tool")),
            ("src/bin/tool/part.rs", Some("--bin tool")),
            ("tests/api.rs", Some("--test api")),
            ("tests/it/cases.rs", Some("--test it")),
            ("tests/common/mod.rs", None),
            ("examples/demo.rs", Some("--example show")),
            ("examples/other.rs", Some("--example other")),
            ("benches/fast.rs", Some("--bench fast")),
            ("checks/odd.rs", Some("--test odd")),
            ("build.rs", None),
        ] {
            assert_eq!(args(rel).as_deref(), expected, "{rel}");
        }
        assert_eq!(of_file(dir.path(), "examples/demo.rs").unwrap().features, ["ui"]);
    }

    #[test]
    fn a_manifest_names_its_targets_or_turns_the_search_off() {
        let dir = package(&[
            (
                "Cargo.toml",
                "[package]\nname = \"app\"\nautotests = false\n[[bin]]\nname = \"run\"\npath = \"src/main.rs\"\n[[test]]\nname = \"api\"\n",
            ),
            ("src/main.rs", ""),
        ]);
        let args = |rel: &str| of_file(dir.path(), rel).map(|s| s.args.join(" "));
        assert_eq!(args("src/main.rs").as_deref(), Some("--bin run"));
        assert_eq!(args("src/module.rs").as_deref(), Some("--bin run"));
        assert_eq!(args("tests/api.rs").as_deref(), Some("--test api"));
        assert_eq!(args("tests/other.rs"), None);
    }
}
