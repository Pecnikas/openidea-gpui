//! Run icons in build files: the binaries and examples of `Cargo.toml`, the commands of `pyproject.toml`, the tasks that a
//! Gradle script declares, the lanes of a `Fastfile`, and dev, build and preview of a Vite configuration. Read from the text; nothing is run for it.

use crate::exec::targets::{Kind, Target};
use ide_run::RunConfig;
use regex::Regex;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

const VITE: [&str; 3] = ["dev", "build", "preview"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum File {
    Cargo,
    Pyproject,
    Gradle,
    Vite,
    Fastfile,
}

fn file_of(rel: &str) -> Option<File> {
    let name = rel.rsplit(['/', '\\']).next()?;
    Some(match name {
        "Cargo.toml" => File::Cargo,
        "pyproject.toml" => File::Pyproject,
        "Fastfile" => File::Fastfile,
        _ if name.ends_with(".gradle") || name.ends_with(".gradle.kts") => File::Gradle,
        _ if name.starts_with("vite.config.") => File::Vite,
        _ => return None,
    })
}

pub fn has_targets(rel: &str) -> bool {
    file_of(rel).is_some()
}

fn target(row: usize, name: &str, path: &[&str]) -> Target {
    let path = path.iter().map(|part| (*part).to_owned()).collect();
    Target { row: row as u32, kind: Kind::Entry, name: name.to_owned(), path }
}

/// The targets of `text`; their `path` says what runs them.
pub fn targets(rel: &str, text: &str) -> Vec<Target> {
    match file_of(rel) {
        Some(File::Cargo) => cargo(text),
        Some(File::Pyproject) => scripts(text),
        Some(File::Gradle) => tasks(text),
        Some(File::Fastfile) => crate::lang::native::fastlane::targets(text),
        Some(File::Vite) => {
            static CONFIG: LazyLock<Regex> = LazyLock::new(|| {
                Regex::new(r"^\s*(?:export\s+default\b|module\.exports\s*=)").expect("a valid pattern")
            });
            let row = text.lines().position(|line| CONFIG.is_match(line));
            row.map(|row| target(row, VITE[0], &["vite"])).into_iter().collect()
        }
        None => Vec::new(),
    }
}

/// The value of `key = "value"` in a line of TOML.
fn value<'t>(line: &'t str, key: &str) -> Option<&'t str> {
    let rest = line.trim_start().strip_prefix(key)?.trim_start().strip_prefix('=')?.trim_start();
    let quote = rest.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    rest[1..].split(quote).next().filter(|value| !value.is_empty())
}

fn header(line: &str) -> Option<&str> {
    let line = line.split('#').next()?.trim();
    line.starts_with('[').then_some(line)
}

/// `[[bin]]`, `[[example]]`, `[[test]]` and `[[bench]]`, with the icon on the header.
fn cargo(text: &str) -> Vec<Target> {
    let mut out = Vec::new();
    let mut open: Option<(usize, &str, &str)> = None;
    for (row, line) in text.lines().enumerate() {
        if let Some(header) = header(line) {
            open = match header {
                "[[bin]]" => Some((row, "run", "--bin")),
                "[[example]]" => Some((row, "run", "--example")),
                "[[test]]" => Some((row, "test", "--test")),
                "[[bench]]" => Some((row, "bench", "--bench")),
                _ => None,
            };
        } else if let Some((at, command, option)) = open
            && let Some(name) = value(line, "name")
        {
            out.push(target(at, name, &["cargo", command, option, name]));
            open = None;
        }
    }
    out
}

/// The commands a Python project installs.
fn scripts(text: &str) -> Vec<Target> {
    let mut out = Vec::new();
    let mut within = false;
    for (row, line) in text.lines().enumerate() {
        if let Some(header) = header(line) {
            within = matches!(header, "[project.scripts]" | "[project.gui-scripts]" | "[tool.poetry.scripts]");
        } else if within {
            let name = line.split('=').next().unwrap_or_default().trim();
            let plain = name.trim_matches(['"', '\'']);
            if let Some(entry) = value(line, name).filter(|entry| entry.contains(':') && !plain.is_empty()) {
                out.push(target(row, plain, &["python", entry]));
            }
        }
    }
    out
}

/// `tasks.register("name")`, `task name` and the other ways a script declares a task, or sets up one it knows.
fn tasks(text: &str) -> Vec<Target> {
    static DECLARED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"^\s*(?:tasks\.(?:register|create)(?:<[^>]*>)?\s*\(\s*["']([\w.-]+)["']|task(?:\s*\(\s*|\s+)["']?(\w[\w-]*)["']?|(?:val|def)\s+(\w+)\s+by\s+tasks\.(?:registering|creating)|tasks\.(?:named(?:<[^>]*>)?\s*\(\s*["']([\w.-]+)["']\s*\)|(test|build|check|jar|run))\s*\{)"#,
        )
        .expect("a valid pattern")
    });
    let mut comment = false;
    let mut out: Vec<Target> = Vec::new();
    for (row, line) in text.lines().enumerate() {
        let was_comment = comment;
        comment =
            if comment { !line.contains("*/") } else { line.trim_start().starts_with("/*") && !line.contains("*/") };
        if was_comment {
            continue;
        }
        let Some(found) = DECLARED.captures(line) else { continue };
        let Some(name) = (1..found.len()).find_map(|n| found.get(n)) else { continue };
        if !out.iter().any(|t| t.name == name.as_str()) {
            out.push(target(row, name.as_str(), &["gradle", name.as_str()]));
        }
    }
    out
}

/// The targets of the menu a Vite configuration opens.
pub fn commands(target: &Target) -> Vec<Target> {
    if !is_listed(target) {
        return Vec::new();
    }
    VITE.iter().map(|name| Target { name: (*name).to_owned(), ..target.clone() }).collect()
}

/// Whether the icon stands for several commands, of which none is the main one.
pub fn is_listed(target: &Target) -> bool {
    target.kind == Kind::Entry && target.path.first().is_some_and(|by| by == "vite")
}

pub fn config(target: &Target, file: &Path, rel: &str) -> Option<RunConfig> {
    let dir = file.parent()?;
    let project = if ide_core::host_path::is_absolute(rel, file) {
        dir
    } else {
        file.ancestors().nth(Path::new(rel).components().count())?
    };
    let words = |words: &[&str]| words.iter().map(|word| (*word).to_owned()).collect::<Vec<_>>();
    if target.path.first().is_some_and(|by| by == crate::lang::native::fastlane::BY) {
        return crate::lang::native::fastlane::config(&target.name, file, project);
    }
    let path: Vec<&str> = target.path.iter().map(String::as_str).collect();
    let (kind, command, args, cwd): (&str, String, Vec<String>, PathBuf) = match path[..] {
        ["cargo", ref args @ ..] => ("cargo", "cargo".into(), words(args), dir.into()),
        ["python", entry] => {
            let text = std::fs::read_to_string(file).unwrap_or_default();
            let has = |lock: &str, table: &str| dir.join(lock).is_file() || text.contains(table);
            if has("uv.lock", "[tool.uv") {
                ("python", "uv".into(), words(&["run", &target.name]), dir.into())
            } else if has("poetry.lock", "[tool.poetry") {
                ("python", "poetry".into(), words(&["run", &target.name]), dir.into())
            } else {
                // What the installed command does, without installing the project.
                let (module, function) = entry.split('[').next()?.trim().split_once(':')?;
                let plain = |name: &str| name.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '.'));
                if !plain(module) || !plain(function) {
                    return None;
                }
                let first = function.split('.').next()?;
                let code = format!("import sys; from {module} import {first}; sys.exit({function}())");
                let cwd =
                    if dir.join("src").join(module.split('.').next()?).is_dir() { dir.join("src") } else { dir.into() };
                ("python", "python".into(), words(&["-c", &code]), cwd)
            }
        }
        ["gradle", task] => {
            let is_build = |d: &&Path| crate::lang::jvm::build::is_gradle_root(d);
            let build = file.ancestors().skip(1).take_while(|d| d.starts_with(project)).find(is_build).unwrap_or(dir);
            let module = dir.strip_prefix(build).ok()?;
            let module: String = module.components().map(|c| format!(":{}", c.as_os_str().to_string_lossy())).collect();
            let task = if module.is_empty() { task.to_owned() } else { format!("{module}:{task}") };
            let command = crate::exec::targets::nearest_wrapper(file, project, build, "gradlew");
            ("gradle", command.unwrap_or_else(|| "gradle".into()), vec![task], build.into())
        }
        ["vite"] => {
            let (command, lead): (&str, &[&str]) = match ide_core::project_roots::package_manager(dir) {
                "pnpm" => ("pnpm", &["exec"]),
                "yarn" => ("yarn", &[]),
                "bun" => ("bunx", &[]),
                _ => ("npx", &[]),
            };
            ("shell", command.into(), [words(lead), words(&["vite", &target.name])].concat(), dir.into())
        }
        _ => return None,
    };
    let is_test = path.get(1) == Some(&"test");
    let name = if is_listed(target) { format!("vite {}", target.name) } else { target.name.clone() };
    Some(RunConfig {
        id: format!("gutter:{rel}:{}:{}", path.first()?, target.name),
        name,
        kind: kind.into(),
        command,
        args,
        cwd: Some(cwd.into()),
        env: Default::default(),
        detected: false,
        is_test,
        debug_adapter: (kind == "cargo").then(|| "codelldb".to_owned()),
        allow_parallel: false,
        extras: Default::default(),
    })
}

/// The build script of the project that `project(":core")` or `include(":core")` names at `offset` of a Gradle script.
pub fn gradle_project(file: &Path, text: &str, offset: usize) -> Option<PathBuf> {
    static NAMED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"\b(?:project|include)\b(?:\s*\(?\s*(?:path\s*[:=]\s*)?)((?:["'][\w:./-]*["']\s*,?\s*)+)"#)
            .expect("a valid pattern")
    });
    static PATH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"["']([\w:./-]+)["']"#).expect("a valid pattern"));
    if file_of(file.file_name()?.to_str()?) != Some(File::Gradle) {
        return None;
    }
    let all = NAMED.captures_iter(text).filter_map(|found| found.get(1));
    let list = all.into_iter().find(|list| list.range().contains(&offset))?;
    let name = PATH
        .captures_iter(list.as_str())
        .filter_map(|found| found.get(1))
        .find(|name| (list.start() + name.start()..=list.start() + name.end()).contains(&offset))?;
    let inside = name.as_str().trim_start_matches(':').replace(':', "/");
    let is_build = |d: &&Path| crate::lang::jvm::build::is_gradle_root(d);
    let folder = file.ancestors().skip(1).find(is_build)?.join(inside);
    let scripts = ["build.gradle.kts", "build.gradle"].map(|script| folder.join(script));
    scripts.into_iter().find(|script| script.is_file()).or_else(|| folder.is_dir().then_some(folder))
}

/// The file or folder that the string at `offset` of a Vite or Vitest configuration names: an `alias`, the `root`, an
/// `input`. Nothing of the configuration is run, so only paths that are written out are followed.
pub fn vite_path(file: &Path, text: &str, offset: usize) -> Option<PathBuf> {
    static ROOT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?m)^\s*root\s*:\s*["'`]([^"'`$\n]+)["'`]"#).expect("a valid pattern"));
    let name = file.file_name()?.to_str()?;
    if !["vite.config.", "vitest.config.", "vitest.workspace."].iter().any(|start| name.starts_with(start)) {
        return None;
    }
    let start = text.get(..offset)?.rfind('\n').map_or(0, |at| at + 1);
    let line = text[start..].lines().next()?;
    let mut open: Option<(usize, char)> = None;
    let written = line.char_indices().find_map(|(at, c)| match open {
        None if matches!(c, '"' | '\'' | '`') => {
            open = Some((at + 1, c));
            None
        }
        Some((from, quote)) if c == quote => {
            open = None;
            (start + from..=start + at).contains(&offset).then(|| &line[from..at])
        }
        _ => None,
    })?;
    if written.is_empty() || written.contains("://") || written.contains(['*', '$']) {
        return None;
    }
    let dir = file.parent()?;
    let root = ROOT.captures(text).map(|found| dir.join(&found[1])).filter(|root| root.is_dir());
    // `/src` starts at the root of the site.
    let inside = written.trim_start_matches('/');
    let mut places = [root.as_deref(), Some(dir)].into_iter().flatten().map(|base| base.join(inside));
    let found = places.find(|path| !inside.is_empty() && path.exists())?;
    dunce::canonicalize(found).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn project_paths_lead_to_their_scripts() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for path in ["settings.gradle.kts", "core/build.gradle.kts", "libs/ui/build.gradle", "app/build.gradle.kts"] {
            std::fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
            std::fs::write(root.join(path), "").unwrap();
        }
        let leads = |file: &str, text: &str, at: &str| {
            let found = gradle_project(&root.join(file), text, text.find(at).unwrap() + 1)?;
            Some(found.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/"))
        };
        let settings = "// й\r\ninclude(\":core\", \":libs:ui\")\r\ninclude ':gone'\r\n";
        assert_eq!(leads("settings.gradle.kts", settings, ":core").as_deref(), Some("core/build.gradle.kts"));
        assert_eq!(leads("settings.gradle.kts", settings, ":libs").as_deref(), Some("libs/ui/build.gradle"));
        assert_eq!(leads("settings.gradle.kts", settings, ":gone"), None);
        let script = "api(project(\":core\"))\nimplementation project(path: ':libs:ui')\napi(\"a:core\")\n";
        assert_eq!(leads("app/build.gradle.kts", script, ":core").as_deref(), Some("core/build.gradle.kts"));
        assert_eq!(leads("app/build.gradle.kts", script, ":libs").as_deref(), Some("libs/ui/build.gradle"));
        assert_eq!(leads("app/build.gradle.kts", script, "a:core"), None);
    }

    #[test]
    fn paths_of_a_vite_configuration_lead_to_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(dir.path()).unwrap();
        for path in ["site/src/a.ts", "src/a.ts", "site/index.html"] {
            std::fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
            std::fs::write(root.join(path), "").unwrap();
        }
        let text = "// й\r\nexport default {\r\n  root: './site',\r\n  a: new URL(\"./src\", x), b: \"/src/a.ts\",\r\n  input: 'index.html', c: 'gone.ts', d: 'react'\r\n}\r\n";
        let leads = |at: &str| {
            let found = vite_path(&root.join("vite.config.ts"), text, text.find(at).unwrap() + 1)?;
            Some(found.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/"))
        };
        assert_eq!(leads("./site").as_deref(), Some("site"));
        assert_eq!(leads("/src/a").as_deref(), Some("site/src/a.ts"));
        assert_eq!(leads("index.html").as_deref(), Some("site/index.html"));
        assert_eq!((leads("gone"), leads("react"), leads("export")), (None, None, None));
        assert!(vite_path(&root.join("a.ts"), text, text.find("./site").unwrap()).is_none());
    }

    fn rows(rel: &str, text: &str) -> Vec<(u32, String)> {
        let windows: Vec<_> = targets(rel, &text.replace('\n', "\r\n")).into_iter().map(|t| (t.row, t.name)).collect();
        let unix: Vec<_> = targets(rel, text).into_iter().map(|t| (t.row, t.name)).collect();
        assert_eq!(unix, windows, "the same with CRLF");
        unix
    }

    fn run(dir: &Path, rel: &str, text: &str, name: &str) -> (String, Vec<String>, PathBuf) {
        let file = dir.join(rel);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, text).unwrap();
        let found = targets(rel, text).into_iter().flat_map(|t| if is_listed(&t) { commands(&t) } else { vec![t] });
        let config = config(&found.into_iter().find(|t| t.name == name).unwrap(), &file, rel).unwrap();
        (config.command, config.args, config.cwd.unwrap().strip_prefix(dir).unwrap().to_path_buf())
    }

    #[test]
    fn cargo_targets_have_an_icon_on_their_table() {
        let text = "[package]\nname = \"a\" # й\n\n[[bin]]\nname = \"shop\"\npath = \"src/a.rs\"\n\n[[example]] # one\npath = \"x.rs\"\nname = 'demo'\n\n[[test]]\nname = \"";
        assert_eq!(rows("a/Cargo.toml", text), [(3, "shop".into()), (7, "demo".into())]);
        let dir = tempfile::tempdir().unwrap();
        let (command, args, cwd) = run(dir.path(), "a/Cargo.toml", text, "demo");
        assert_eq!((command.as_str(), args.join(" ").as_str(), cwd), ("cargo", "run --example demo", "a".into()));
    }

    #[test]
    fn python_commands_run_with_the_tool_of_the_project() {
        let text = "[project]\nname = \"a\"\n[project.scripts]\nshop = \"shop.cli:main\"\n\"my-app\" = 'shop:app.run'\nbad = \"shop\"\n[tool.x]\ny = \"a:b\"\n";
        assert_eq!(rows("pyproject.toml", text), [(3, "shop".into()), (4, "my-app".into())]);
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src/shop")).unwrap();
        let (command, args, cwd) = run(dir.path(), "pyproject.toml", text, "my-app");
        assert_eq!((command.as_str(), cwd), ("python", "src".into()));
        assert_eq!(args[1], "import sys; from shop import app; sys.exit(app.run())");
        std::fs::write(dir.path().join("uv.lock"), "").unwrap();
        let (command, args, _) = run(dir.path(), "pyproject.toml", text, "shop");
        assert_eq!((command.as_str(), args.join(" ").as_str()), ("uv", "run shop"));
    }

    #[test]
    fn gradle_tasks_run_in_their_build() {
        let text = "// tasks.register(\"no\")\n/*\ntasks.register(\"no\")\n*/\ntasks.register<Copy>(\"report\") {\n}\nval docs by tasks.registering\n tasks.withType<Jar> { }\ntask hello {\n}\ntasks.named(\"jar\") { }\ntasks.test {\n}\ntasks.withType<Test> { }\n";
        let names = [(4, "report"), (6, "docs"), (8, "hello"), (10, "jar"), (11, "test")];
        assert_eq!(rows("build.gradle.kts", text), names.map(|(row, name)| (row, name.to_owned())));
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("settings.gradle.kts"), "").unwrap();
        let (command, args, cwd) = run(dir.path(), "app/core/build.gradle.kts", text, "report");
        assert_eq!((command.as_str(), args, cwd), ("gradle", vec![":app:core:report".to_owned()], "".into()));
    }

    #[test]
    fn a_vite_configuration_runs_its_commands() {
        let text = "import { defineConfig } from \"vite\";\n\nexport default defineConfig({});\n";
        assert_eq!(rows("web/vite.config.ts", text), [(2, "dev".into())]);
        assert!(rows("web/vite.ts", text).is_empty());
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("web")).unwrap();
        std::fs::write(dir.path().join("web/pnpm-lock.yaml"), "").unwrap();
        let (command, args, cwd) = run(dir.path(), "web/vite.config.ts", text, "preview");
        assert_eq!((command.as_str(), args.join(" ").as_str(), cwd), ("pnpm", "exec vite preview", "web".into()));
    }
}
