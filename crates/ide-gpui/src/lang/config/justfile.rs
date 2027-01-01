//! The run icons of a justfile, `justfile` or `*.just`: its recipes and the configuration that runs one of them.
//! Problems, completion and Go to Declaration are in `ide-formats`.

use crate::exec::targets::{Kind, Target};
use ide_run::RunConfig;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub fn is_justfile(rel: &str) -> bool {
    let name = rel.rsplit(['/', '\\']).next().unwrap_or(rel);
    is_default(name) || name.strip_suffix(".just").is_some_and(|n| !n.is_empty())
}

/// The names `just` finds by itself, in any case.
fn is_default(name: &str) -> bool {
    name.eq_ignore_ascii_case("justfile") || name.eq_ignore_ascii_case(".justfile")
}

pub fn targets(text: &str) -> Vec<Target> {
    let recipes = ide_formats::just::recipes(text).into_iter();
    recipes.map(|(row, name, _)| Target { row, kind: Kind::Just, name, path: Vec::new() }).collect()
}

/// The justfile that `file` is a part of, and the modules on the way to it. All the icons of a file ask at once: the last
/// answer is kept for a moment.
fn owner(file: &Path) -> Option<(PathBuf, String)> {
    type Answer = (PathBuf, Instant, Option<(PathBuf, String)>);
    static LAST: Mutex<Option<Answer>> = Mutex::new(None);
    const KEPT: Duration = Duration::from_secs(2);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((path, at, answer)) = &*last
        && path == file
        && at.elapsed() < KEPT
    {
        return answer.clone();
    }
    let read = |path: &Path| {
        let small =
            std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() <= crate::exec::targets::MAX_SCAN as u64);
        small.then(|| std::fs::read_to_string(path).ok()).flatten()
    };
    let answer = ide_formats::just::owner(file, &read);
    *last = Some((file.to_owned(), Instant::now(), answer.clone()));
    answer
}

/// `just <recipe>` in the file's folder, under the id run detection gives it (`just:test`, `just:test:app` below the
/// root). A recipe of a `.just` file runs from the justfile that imports it or has it as a module (`just ci::test`), and
/// with `--justfile` when there is none.
pub fn config(recipe: &str, file: &Path, rel: &str) -> Option<RunConfig> {
    let name = file.file_name()?.to_str()?;
    let dir = Path::new(rel).parent().filter(|d| !d.as_os_str().is_empty());
    let folder = dir.map(ide_core::ipc_path::to_ipc);
    let part = if is_default(name) { None } else { Some(owner(file)) };
    let (id, args, cwd) = match part {
        None => {
            let id = folder.as_ref().map_or(format!("just:{recipe}"), |d| format!("just:{recipe}:{d}"));
            (id, vec![recipe.to_owned()], dir.map(Path::to_path_buf))
        }
        Some(owner) => {
            let id = format!("context:just:{rel}:{recipe}");
            match owner {
                Some((justfile, modules)) => {
                    let cwd = justfile.parent().map(Path::to_path_buf);
                    (id, vec![format!("{modules}{recipe}")], cwd)
                }
                None => (id, vec!["--justfile".into(), name.to_owned(), recipe.to_owned()], dir.map(Path::to_path_buf)),
            }
        }
    };
    let title = args.last().cloned().unwrap_or_default();
    Some(RunConfig {
        id,
        name: folder.as_ref().map_or(format!("just {title}"), |d| format!("{d}: just {title}")),
        kind: "just".into(),
        command: "just".into(),
        args,
        cwd: cwd.map(Into::into),
        env: Default::default(),
        detected: false,
        is_test: recipe == "test",
        debug_adapter: None,
        allow_parallel: false,
        extras: ide_run::RunExtras { module: folder, ..Default::default() },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_recipe_has_an_icon() {
        let text = "set quiet\nx := 'a: b'\n\n# Builds.\n[group('a')]\nbuild target='x': lint\n    echo a: b\nlint:\n_hidden:\n";
        let found: Vec<_> = targets(text).into_iter().map(|t| (t.row, t.name)).collect();
        assert_eq!(found, [(5, "build".to_owned()), (7, "lint".to_owned()), (8, "_hidden".to_owned())]);
        for name in ["justfile", "Justfile", "app/.justfile", "ci\\release.just"] {
            assert!(is_justfile(name), "{name}");
        }
        assert!(!is_justfile(".just") && !is_justfile("justfile.md"));
    }

    #[test]
    fn a_recipe_runs_from_its_justfile() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let write = |rel: &str, text: &str| {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write("app/justfile", "import 'just/common.just'\nmod ci\n");
        write("app/just/common.just", "clean:\n");
        write("app/ci/mod.just", "test:\n");
        write("tools.just", "fmt:\n");
        let of = |recipe: &str, rel: &str| config(recipe, &root.join(rel), rel).unwrap();
        let own = of("test", "app/justfile");
        assert_eq!(
            (own.id.as_str(), own.args.as_slice(), own.is_test),
            ("just:test:app", &["test".to_owned()][..], true)
        );
        assert_eq!(own.cwd.unwrap().0, PathBuf::from("app"));
        assert_eq!(of("test", "justfile").id, "just:test");
        let imported = of("clean", "app/just/common.just");
        assert_eq!((imported.args.as_slice(), imported.cwd.unwrap().0), (&["clean".to_owned()][..], root.join("app")));
        assert_eq!(of("test", "app/ci/mod.just").args, ["ci::test"]);
        assert_eq!(of("fmt", "tools.just").args, ["--justfile", "tools.just", "fmt"]);
    }
}
