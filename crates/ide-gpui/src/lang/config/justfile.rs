//! The run icons of a justfile, `justfile` or `*.just`: its recipes and the configuration that runs one of them.
//! Problems, completion and Go to Declaration are in `ide-formats`.

use crate::app::locale;
use crate::exec::targets::{Kind, Target};
use crate::ui::prompt::{Choice, Overlay, Prompt, Validate};
use gpui_kit::{App, Entity, Task, Window};
use ide_run::RunConfig;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// The files of a folder that a pattern of a justfile is compared with.
const MAX_NAMES: usize = 2000;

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
    // What a justfile names may be on the share of another server, which Windows would sign in to.
    let allowed = |path: &Path| ide_vfs::content_path_allowed(path, &[file]);
    let read = |path: &Path| {
        let small = allowed(path)
            && std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() <= crate::exec::targets::MAX_SCAN as u64);
        small.then(|| std::fs::read_to_string(path).ok()).flatten()
    };
    let list = |folder: &Path| {
        let entries = allowed(folder).then(|| std::fs::read_dir(folder).ok()).flatten();
        let names = entries.into_iter().flatten().flatten().map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            if entry.path().is_dir() { name + "/" } else { name }
        });
        let mut names: Vec<String> = names.take(MAX_NAMES).collect();
        names.sort();
        names
    };
    let answer = ide_formats::just::owner(file, &ide_formats::just::Disk { read: &read, list: &list });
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

/// The parameters that the recipe of `config` can't run without, when the configuration gives it nothing. `text` is the
/// file that has the recipe.
pub fn missing_arguments(config: &RunConfig, text: &str) -> Vec<String> {
    let recipe = match config.args.as_slice() {
        [recipe] => recipe,
        [flag, _, recipe] if flag == "--justfile" => recipe,
        _ => return Vec::new(),
    };
    if config.kind != "just" {
        return Vec::new();
    }
    let name = recipe.rsplit("::").next().unwrap_or(recipe);
    let found = ide_formats::just::recipes(text).into_iter().find(|(_, n, _)| n == name);
    found.map(|(_, _, needed)| needed).unwrap_or_default()
}

/// Asks for the values of `needed`, then hands over the configuration that gives them to its recipe.
pub fn ask_arguments(
    config: RunConfig,
    needed: Vec<String>,
    overlay: &Entity<Overlay>,
    window: &mut Window,
    cx: &mut App,
    run: impl FnOnce(RunConfig, &mut Window, &mut App) + 'static,
) {
    let recipe = config.args.last().cloned().unwrap_or_default();
    let prompt = Prompt {
        title: locale::message("Run '{name}'", "name", &recipe),
        body: locale::message("Values for its parameters, in this order: {names}", "names", &needed.join(", ")),
        input: Some(String::new()),
        choices: vec![
            Choice::new("Run", move |typed, window, cx| {
                let mut config = config;
                config.args.extend(ide_run::import::split_args(&typed.unwrap_or_default()));
                run(config, window, cx)
            })
            .primary(),
            Choice::cancel(),
        ],
    };
    let check: Validate = Rc::new(move |typed, _| {
        let given = ide_run::import::split_args(&typed).len();
        let left = needed.get(given..).filter(|left| !left.is_empty());
        Task::ready(left.map(|left| locale::message("No value for {names}", "names", &left.join(", "))))
    });
    overlay.update(cx, |o, cx| o.ask_validated(prompt, check, window, cx));
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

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

    #[test]
    fn a_recipe_asks_for_what_it_cannot_run_without() {
        let text = "build:\ndeploy env version='1' +hosts:\n";
        let mut deploy = config("deploy", Path::new("/p/justfile"), "justfile").unwrap();
        assert_eq!(missing_arguments(&deploy, text), ["env", "hosts"]);
        deploy.args = vec!["ci::deploy".into()];
        assert_eq!(missing_arguments(&deploy, text), ["env", "hosts"]);
        deploy.args = vec!["deploy".into(), "prod".into()];
        assert_eq!(missing_arguments(&deploy, text), [""; 0]);
        let build = config("build", Path::new("/p/justfile"), "justfile").unwrap();
        assert_eq!(missing_arguments(&build, text), [""; 0]);
    }
}
